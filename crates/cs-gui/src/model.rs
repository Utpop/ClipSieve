//! Interface data model: what the pages show and how it is filtered.
//!
//! The model is a projection of the pipeline's library, never a second source of
//! truth. Everything here is derived from a [cs_pipeline::FullLibrary] plus the
//! user's current filter and selection, so a reload rebuilds it wholesale instead
//! of trying to patch it in place.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use cs_core::{FileId, MemberRole, RelationKind, TimeRange};
use cs_pipeline::FullLibrary;
use cs_store::{FileRow, FileStatus, FingerprintStat};

/// The pages the navigation rail can show.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub enum Page {
    /// Scan tasks and their progress.
    Tasks,
    /// Full-length duplicate groups.
    Duplicates,
    /// Pairs that are similar but not containment.
    Similar,
    /// Sub-clip containment.
    Clips,
    /// What previous runs did.
    History,
    /// Settings.
    Settings,
}

impl Page {
    /// Pages in rail order.
    pub const ALL: [Self; 6] = [
        Self::Tasks,
        Self::Duplicates,
        Self::Similar,
        Self::Clips,
        Self::History,
        Self::Settings,
    ];

    /// Label shown in the rail.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Tasks => "扫描任务",
            Self::Duplicates => "重复视频",
            Self::Similar => "相似视频",
            Self::Clips => "重复片段",
            Self::History => "扫描历史",
            Self::Settings => "设置",
        }
    }

    /// Icon shown beside the label.
    #[must_use]
    pub fn icon(self) -> crate::icons::Icon {
        use crate::icons::Icon;
        match self {
            Self::Tasks => Icon::Scan,
            Self::Duplicates => Icon::Layers,
            Self::Similar => Icon::Copy,
            Self::Clips => Icon::Scissors,
            Self::History => Icon::History,
            Self::Settings => Icon::Settings,
        }
    }

    /// Which relation kinds the page lists.
    ///
    /// The list is a fallback group kind for the two group pages and the complete
    /// pair set for the clip page; what a group page shows is decided from groups
    /// by [LibraryView::groups_for], because one group can hold copies and clips at
    /// once while the clusterer records only a single dominant kind.
    #[must_use]
    pub fn kinds(self) -> &'static [RelationKind] {
        match self {
            Self::Duplicates => &[
                RelationKind::Identical,
                RelationKind::SameContent,
                RelationKind::Cropped,
                RelationKind::Flipped,
            ],
            Self::Similar => &[RelationKind::Similar],
            Self::Clips => &[RelationKind::SubClip],
            _ => &[],
        }
    }

    /// True when the page lists video content rather than tasks or settings.
    #[must_use]
    pub fn is_library(self) -> bool {
        matches!(self, Self::Duplicates | Self::Similar | Self::Clips)
    }

    /// True when the detail panel belongs on this page.
    ///
    /// The panel used to appear whenever a file was focused as well, which meant that
    /// after clicking one video it followed the user into 设置 and 扫描历史 and could
    /// never be closed again. Visibility is a property of the page, not of the selection.
    #[must_use]
    pub fn shows_detail(self) -> bool {
        self.is_library()
    }
}

/// List or thumbnail presentation.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, serde::Serialize, serde::Deserialize)]
pub enum ViewMode {
    /// One row per file, virtualised.
    #[default]
    List,
    /// A grid of thumbnails.
    Thumbnails,
}

/// How the file rows are ordered inside a group.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, serde::Serialize, serde::Deserialize)]
pub enum SortKey {
    /// Longest first, then by path: the source ends up first.
    #[default]
    Duration,
    /// Largest first.
    Size,
    /// Highest evidence score first.
    Similarity,
    /// Alphabetical by file name.
    Name,
}

impl SortKey {
    /// Values in the order the sort menu shows them.
    pub const ALL: [Self; 4] = [Self::Duration, Self::Size, Self::Similarity, Self::Name];

    /// Label shown in the menu.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Duration => "时长",
            Self::Size => "大小",
            Self::Similarity => "相似度",
            Self::Name => "文件名",
        }
    }
}

/// User filter over the listed files.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Filter {
    /// Free text matched against the file name and the folder path.
    pub query: String,
    /// Minimum duration in seconds, zero for no bound.
    pub min_secs: f64,
    /// Maximum duration in seconds, zero for no bound.
    pub max_secs: f64,
    /// Hide files whose decode failed.
    pub hide_failed: bool,
    /// Keep only files that share audio.
    pub require_audio: bool,
}

impl Filter {
    /// True when the filter would hide nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.query.trim().is_empty()
            && self.min_secs <= 0.0
            && self.max_secs <= 0.0
            && !self.hide_failed
            && !self.require_audio
    }

    /// True when a file passes the filter.
    #[must_use]
    pub fn accepts(&self, row: &FileRow, stat: Option<&FingerprintStat>) -> bool {
        if self.hide_failed && row.status == FileStatus::DecodeFailed {
            return false;
        }
        if self.require_audio {
            let has_audio = stat.is_some_and(|s| s.words > 0);
            if !has_audio {
                return false;
            }
        }
        let secs = row.duration_ms.unwrap_or(0) as f64 / 1000.0;
        if self.min_secs > 0.0 && secs < self.min_secs {
            return false;
        }
        if self.max_secs > 0.0 && secs > self.max_secs {
            return false;
        }
        let query = self.query.trim().to_lowercase();
        if query.is_empty() {
            return true;
        }
        let name = row
            .path
            .file_name()
            .map(|n| n.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if name.contains(&query) {
            return true;
        }
        row.path
            .parent()
            .map(|p| p.to_string_lossy().to_lowercase().contains(&query))
            .unwrap_or(false)
    }
}

/// One file as a page renders it.
#[derive(Clone, Debug)]
pub struct FileEntry {
    /// Database identity.
    pub id: FileId,
    /// Absolute path.
    pub path: PathBuf,
    /// Size in bytes.
    pub size: u64,
    /// Duration in milliseconds.
    pub duration_ms: u64,
    /// Frame size, when known.
    pub resolution: Option<(u32, u32)>,
    /// Codec name, when known.
    pub codec: String,
    /// Lifecycle state.
    pub status: FileStatus,
    /// Fingerprint counters.
    pub stat: FingerprintStat,
}

impl FileEntry {
    /// File name without its folder.
    #[must_use]
    pub fn name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| self.path.display().to_string())
    }

    /// Folder that contains the file.
    #[must_use]
    pub fn folder(&self) -> String {
        self.path
            .parent()
            .map(|p| p.display().to_string())
            .unwrap_or_default()
    }

    /// Duration formatted as H:MM:SS, or an em dash when unknown.
    #[must_use]
    pub fn duration_text(&self) -> String {
        if self.duration_ms == 0 {
            return "—".to_string();
        }
        format_clock(self.duration_ms)
    }

    /// Resolution formatted as WxH, or an em dash when unknown.
    #[must_use]
    pub fn resolution_text(&self) -> String {
        match self.resolution {
            Some((w, h)) => format!("{w}×{h}"),
            None => "—".to_string(),
        }
    }
}

/// One row in the transparent credibility calculation.
#[derive(Clone, Debug, PartialEq)]
pub struct CredibilityItem {
    /// Evidence dimension name shown to the user.
    pub label: &'static str,
    /// Measured value and any conversion to a 0-100 evidence strength.
    pub evidence: String,
    /// Evidence strength in 0..=100, or None when the channel is not counted.
    pub strength_pct: Option<f32>,
    /// Original weight of this dimension in percent (15/25/25/20/15).
    pub weight_pct: f32,
    /// Contribution to the normalized weighted score in percentage points.
    pub contribution_pct: f32,
}

/// Credibility breakdown for one duplicate pair relative to its source.
///
/// The score answers "how likely is this video a duplicate", not "how similar
/// does it look". Duration, both-side coverage and every available modality are
/// normalized over the dimensions that actually have evidence, then a small
/// corroboration bonus is added when independent modalities agree. A relation
/// backed by only one modality is capped below certainty.
#[derive(Clone, Debug, PartialEq)]
pub struct Credibility {
    /// Final credibility, 0..=100.
    pub score_pct: f32,
    /// Weighted average of available evidence before bonus and cap, 0..=100.
    pub base_pct: f32,
    /// Multi-modality corroboration bonus in percentage points.
    pub bonus_pct: f32,
    /// Upper bound applied for this number of supporting modalities.
    pub ceiling_pct: f32,
    /// Sum of original weights that had usable evidence, in percent.
    pub active_weight_pct: f32,
    /// How many of audio / visual / AI independently support the relation.
    pub support_channels: u8,
    /// Every dimension, including unavailable ones and their explanation.
    pub items: Vec<CredibilityItem>,
}

impl Credibility {
    /// Final score as a 0..=1 fraction for bars and formatting.
    #[must_use]
    pub fn score(&self) -> f32 {
        (self.score_pct / 100.0).clamp(0.0, 1.0)
    }

    /// True when the single-modality ceiling lowered the weighted total.
    #[must_use]
    pub fn was_capped(&self) -> bool {
        self.base_pct + self.bonus_pct > self.ceiling_pct + 0.05
    }
}

/// Clamps intervals to a timeline and returns the covered share in 0..=1.
fn timeline_coverage(ranges: &[TimeRange], total_ms: u64) -> f32 {
    if total_ms == 0 {
        return 0.0;
    }
    let clipped: Vec<TimeRange> = ranges
        .iter()
        .filter_map(|r| {
            let end = r.end_ms.min(total_ms);
            (end > r.start_ms).then(|| TimeRange::new(r.start_ms, end))
        })
        .collect();
    let covered: u64 = cs_core::types::merge_ranges(clipped)
        .iter()
        .map(TimeRange::len_ms)
        .sum();
    (covered as f32 / total_ms as f32).clamp(0.0, 1.0)
}

/// Credibility weights in percent: duration 15, coverage 25, audio 25, visual 20, AI 15.
const CRED_W_DURATION: f32 = 15.0;
const CRED_W_COVERAGE: f32 = 25.0;
const CRED_W_AUDIO: f32 = 25.0;
const CRED_W_VISUAL: f32 = 20.0;
const CRED_W_AI: f32 = 15.0;
/// Visual sample agreement needed for the visual channel to count as corroboration.
const CRED_VISUAL_SUPPORT_FLOOR: f32 = 0.80;
/// A single supporting modality never claims more than this.
const CRED_SINGLE_CHANNEL_CAP: f32 = 95.0;

/// A member of a displayed group.
#[derive(Clone, Debug)]
pub struct MemberView {
    /// The file.
    pub entry: FileEntry,
    /// Role inside the group.
    pub role: MemberRole,
    /// Offset inside the source, for clips.
    pub offset_ms: Option<u64>,
    /// Intervals shared with the source.
    pub shared: Vec<TimeRange>,
    /// Evidence score of this member against the source.
    pub score: f32,
    /// Transparent "how likely is this a duplicate" breakdown; None for the
    /// source itself and for groups that are only similarity leads.
    pub credibility: Option<Credibility>,
}

/// Which copy to keep when auto-marking duplicates for deletion.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum KeepStrategy {
    /// Balanced video quality: resolution 50%, bitrate 30%, duration 20%.
    #[default]
    Balanced,
    /// Keep the longest duration (tie-break by comprehensive quality).
    Longest,
    /// Keep the highest pixel resolution (tie-break by comprehensive quality).
    HighestResolution,
    /// Keep the largest file size (usually the highest-bitrate copy).
    LargestSize,
}

impl KeepStrategy {
    /// Every strategy in display order.
    pub const ALL: [Self; 4] = [
        Self::Balanced,
        Self::Longest,
        Self::HighestResolution,
        Self::LargestSize,
    ];

    /// Short menu label.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Balanced => "综合质量优先（推荐）",
            Self::Longest => "保留时长最长",
            Self::HighestResolution => "保留分辨率最高",
            Self::LargestSize => "保留体积最大",
        }
    }

    /// Human explanation of how the kept copy is chosen.
    #[must_use]
    pub fn description(self) -> &'static str {
        match self {
            Self::Balanced => {
                "综合质量分 = 分辨率 50% + 码率 30% + 时长 20%，每组保留分数最高的一个，其余完整副本标记为待删除"
            }
            Self::Longest => "每组保留时长最长的一个，时长相同再看综合质量与体积，其余完整副本标记为待删除",
            Self::HighestResolution => {
                "每组保留画面像素最多的一个（先看长×宽像素，再看综合质量），其余完整副本标记为待删除"
            }
            Self::LargestSize => {
                "每组保留文件体积最大的一个（通常码率也最高），体积相同再看综合质量和时长，其余完整副本标记为待删除"
            }
        }
    }
}

/// Result of applying the batch-marking rules to the visible duplicate groups.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MarkPlan {
    /// Files that should be checked for deletion, in group/member order.
    pub marks: Vec<FileId>,
    /// Sum of the sizes of marked files.
    pub release_bytes: u64,
    /// Number of duplicate groups where at least one file would be marked.
    pub groups_touched: usize,
    /// Candidates left unchecked because they exceeded a duration/size limit.
    pub skipped_by_limit: usize,
}

fn entry_pixels(entry: &FileEntry) -> u64 {
    entry
        .resolution
        .map_or(0, |(w, h)| u64::from(w) * u64::from(h))
}

fn entry_bitrate_bps(entry: &FileEntry) -> f64 {
    if entry.duration_ms == 0 {
        0.0
    } else {
        entry.size as f64 * 8.0 / (entry.duration_ms as f64 / 1000.0)
    }
}

fn quality_score(entry: &FileEntry, max_pixels: u64, max_bitrate: f64, max_duration: u64) -> f64 {
    let pixels_share = if max_pixels == 0 {
        0.0
    } else {
        entry_pixels(entry) as f64 / max_pixels as f64
    };
    let bitrate_share = if max_bitrate <= 0.0 {
        0.0
    } else {
        entry_bitrate_bps(entry) / max_bitrate
    };
    let duration_share = if max_duration == 0 {
        0.0
    } else {
        entry.duration_ms as f64 / max_duration as f64
    };
    50.0 * pixels_share + 30.0 * bitrate_share + 20.0 * duration_share
}

/// Returns true when candidate a should be kept instead of b.
fn prefer_keep(
    strategy: KeepStrategy,
    a: &FileEntry,
    b: &FileEntry,
    max_pixels: u64,
    max_bitrate: f64,
    max_duration: u64,
) -> bool {
    let primary = match strategy {
        KeepStrategy::Balanced => {
            let qa = quality_score(a, max_pixels, max_bitrate, max_duration);
            let qb = quality_score(b, max_pixels, max_bitrate, max_duration);
            if (qa - qb).abs() <= 1e-9 {
                std::cmp::Ordering::Equal
            } else {
                qa.partial_cmp(&qb).unwrap_or(std::cmp::Ordering::Equal)
            }
        }
        KeepStrategy::Longest => a.duration_ms.cmp(&b.duration_ms),
        KeepStrategy::HighestResolution => entry_pixels(a).cmp(&entry_pixels(b)),
        KeepStrategy::LargestSize => a.size.cmp(&b.size),
    };
    if primary != std::cmp::Ordering::Equal {
        return primary == std::cmp::Ordering::Greater;
    }
    // Strategy tie-break: comprehensive quality, then size, duration, resolution;
    // exact ties keep the smaller id (usually the original source row) deterministically.
    if strategy != KeepStrategy::Balanced {
        let qa = quality_score(a, max_pixels, max_bitrate, max_duration);
        let qb = quality_score(b, max_pixels, max_bitrate, max_duration);
        if (qa - qb).abs() > 1e-9 {
            return qa > qb;
        }
    }
    let tie = a
        .size
        .cmp(&b.size)
        .then(a.duration_ms.cmp(&b.duration_ms))
        .then(entry_pixels(a).cmp(&entry_pixels(b)))
        .then(b.id.0.cmp(&a.id.0));
    tie == std::cmp::Ordering::Greater
}

/// Builds a deletion-marking plan from the visible duplicate groups.
///
/// Only full-length duplicates (Source/Copy, never Clip members) are considered.
/// One best file is kept per group according to the strategy; every other full
/// copy is a candidate. Optional duration and size limits are applied to
/// candidates only: an over-limit candidate stays unchecked for manual review
/// instead of deleting something longer/larger than the user allowed. The plan
/// never deletes anything by itself; it only returns which checkboxes to mark.
#[must_use]
pub fn plan_batch_marks<'a>(
    groups: impl IntoIterator<Item = &'a GroupView>,
    strategy: KeepStrategy,
    max_duration_ms: Option<u64>,
    max_size_bytes: Option<u64>,
) -> MarkPlan {
    let mut plan = MarkPlan::default();
    for group in groups {
        if group.is_similar() {
            continue;
        }
        let full: Vec<&MemberView> = group
            .members
            .iter()
            .filter(|member| member.role != MemberRole::Clip)
            .collect();
        if full.len() < 2 {
            continue;
        }
        let max_pixels = full
            .iter()
            .map(|member| entry_pixels(&member.entry))
            .max()
            .unwrap_or(0);
        let max_duration = full
            .iter()
            .map(|member| member.entry.duration_ms)
            .max()
            .unwrap_or(0);
        let max_bitrate = full
            .iter()
            .map(|member| entry_bitrate_bps(&member.entry))
            .fold(0.0_f64, f64::max);
        let mut keep_index = 0usize;
        for index in 1..full.len() {
            if prefer_keep(
                strategy,
                &full[index].entry,
                &full[keep_index].entry,
                max_pixels,
                max_bitrate,
                max_duration,
            ) {
                keep_index = index;
            }
        }
        let mut touched = false;
        for (index, member) in full.iter().enumerate() {
            if index == keep_index {
                continue;
            }
            let entry = &member.entry;
            let allowed_duration = max_duration_ms.is_none_or(|limit| entry.duration_ms <= limit);
            let allowed_size = max_size_bytes.is_none_or(|limit| entry.size <= limit);
            if !(allowed_duration && allowed_size) {
                plan.skipped_by_limit += 1;
                continue;
            }
            plan.marks.push(entry.id);
            plan.release_bytes = plan.release_bytes.saturating_add(entry.size);
            touched = true;
        }
        if touched {
            plan.groups_touched += 1;
        }
    }
    plan
}

/// One duplicate group ready to render.
#[derive(Clone, Debug)]
pub struct GroupView {
    /// Group number from the database.
    pub id: u32,
    /// Dominant relation recorded by the clusterer.
    pub kind: RelationKind,
    /// Relation kind the card is labelled with.
    ///
    /// On a group that contains full-length copies the recorded type can be a
    /// containment or a legacy "similar"; the card shows the duplicate relation that
    /// actually justifies listing the group on 重复视频.
    pub display_kind: RelationKind,
    /// The source file.
    pub source: FileId,
    /// Members, source first.
    pub members: Vec<MemberView>,
    /// Bytes that deleting every non-source member would free; zero for Similar groups.
    pub reclaimable_bytes: u64,
    /// True when the group header is expanded.
    pub expanded: bool,
}

impl GroupView {
    /// True when the group is only a similarity review, not a duplicate set.
    #[must_use]
    pub fn is_similar(&self) -> bool {
        self.display_kind == RelationKind::Similar
    }

    /// Stable key for a user-assigned group name: the sorted member file ids.
    /// It survives reloads and re-comparisons as long as the same files stay grouped.
    #[must_use]
    pub fn name_key(&self) -> String {
        let mut ids: Vec<u64> = self.members.iter().map(|m| m.entry.id.0).collect();
        ids.sort_unstable();
        ids.iter().map(u64::to_string).collect::<Vec<_>>().join("-")
    }

    /// Default name shown before the user renames the group.
    #[must_use]
    pub fn default_name(&self) -> String {
        format!("组{}", self.id)
    }

    /// Highest evidence score inside the group.
    #[must_use]
    pub fn best_score(&self) -> f32 {
        self.members.iter().map(|m| m.score).fold(0.0_f32, f32::max)
    }

    /// Overall match degree shown on the duplicate and similar pages.
    ///
    /// It is the mean evidence score of the non-source members against the source,
    /// not the single strongest pair: a three-file group where one member only
    /// reaches 80% must not advertise the other member's 99% as the group degree.
    /// Source members carry no self-pair score and are skipped. If no member score
    /// is available the best score is the fallback.
    #[must_use]
    pub fn degree(&self) -> f32 {
        let mut sum = 0.0f32;
        let mut count = 0usize;
        for member in &self.members {
            if member.role != MemberRole::Source && member.score > 0.0 {
                sum += member.score.clamp(0.0, 1.0);
                count += 1;
            }
        }
        if count == 0 {
            self.best_score().clamp(0.0, 1.0)
        } else {
            (sum / count as f32).clamp(0.0, 1.0)
        }
    }

    /// Mean credibility of the non-source members that have a direct pair to the
    /// source. None means the transparency calculation was not available for any
    /// member (for example a hand-built test projection).
    #[must_use]
    pub fn credibility(&self) -> Option<f32> {
        let mut sum = 0.0_f32;
        let mut count = 0usize;
        for member in &self.members {
            if member.role != MemberRole::Source {
                if let Some(cred) = &member.credibility {
                    sum += cred.score();
                    count += 1;
                }
            }
        }
        if count == 0 {
            None
        } else {
            Some((sum / count as f32).clamp(0.0, 1.0))
        }
    }

    /// Lowest member credibility and its file, for the weak-member warning.
    #[must_use]
    pub fn weakest_credibility(&self) -> Option<(FileId, f32)> {
        self.members
            .iter()
            .filter(|m| m.role != MemberRole::Source)
            .filter_map(|m| m.credibility.as_ref().map(|c| (m.entry.id, c.score())))
            .min_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
    }

    /// Total shared length with the source, over all members.
    #[must_use]
    pub fn shared_ms(&self) -> u64 {
        self.members
            .iter()
            .filter(|m| m.role != MemberRole::Source)
            .flat_map(|m| m.shared.iter())
            .map(TimeRange::len_ms)
            .sum()
    }
}

/// The two categories the clip page splits its comparisons into.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, serde::Serialize, serde::Deserialize)]
pub enum ClipTab {
    /// The source contains the whole clip, leaving only tiny boundary losses.
    #[default]
    Contained,
    /// Part of the clip did not match and needs a human look before deleting.
    Partial,
}

/// One pair of videos shown side by side.
#[derive(Clone, Debug)]
pub struct PairView {
    /// Database identity of the pair.
    pub a: FileId,
    /// Database identity of the pair.
    pub b: FileId,
    /// Relation kind.
    pub kind: RelationKind,
    /// Which side holds the shorter file.
    pub clip_is: cs_core::Side,
    /// Offset of the clip inside the source.
    pub offset_ms: u64,
    /// Duration of the shorter file (the clip), in milliseconds.
    pub clip_ms: u64,
    /// Shared intervals on the source timeline.
    pub segments: Vec<TimeRange>,
    /// Shared intervals on the clip timeline when the matcher recorded them.
    pub clip_ranges: Vec<TimeRange>,
    /// Visual score.
    pub visual_score: f32,
    /// Audio score.
    pub audio_score: Option<f32>,
    /// Embedding score.
    pub ai_score: Option<f32>,
    /// Algorithms that contributed.
    pub algorithms: cs_core::AlgorithmFlags,
}

impl PairView {
    /// Best available score.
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

    /// Total shared length after merging overlaps.
    #[must_use]
    pub fn shared_ms(&self) -> u64 {
        cs_core::types::total_len_ms(&self.segments)
    }

    /// Shared intervals on the clip's own timeline.
    ///
    /// The stored intervals lie on the source timeline. Clipping them to
    /// `offset..offset + clip_ms` before the shift keeps audio that matched outside
    /// the shorter file from inflating its coverage.
    #[must_use]
    pub fn clip_segments(&self) -> Vec<TimeRange> {
        let clamp = |range: TimeRange| {
            let start = range.start_ms.min(self.clip_ms);
            let end = range.end_ms.min(self.clip_ms);
            (end > start).then(|| TimeRange::new(start, end))
        };
        if self.clip_ranges.is_empty() {
            // Rows written before schema v5 carry only source intervals and one
            // offset; shift them onto the clip timeline as a best-effort fallback.
            let clip_end = self.offset_ms.saturating_add(self.clip_ms);
            return cs_core::types::merge_ranges(
                cs_core::types::merge_ranges(self.segments.clone())
                    .into_iter()
                    .filter_map(|range| {
                        let start = range.start_ms.max(self.offset_ms);
                        let end = range.end_ms.min(clip_end);
                        (end > start)
                            .then(|| TimeRange::new(start - self.offset_ms, end - self.offset_ms))
                    })
                    .collect(),
            );
        }
        cs_core::types::merge_ranges(self.clip_ranges.iter().copied().filter_map(clamp).collect())
    }

    /// Part of the clip covered by shared intervals, in milliseconds.
    #[must_use]
    pub fn covered_ms(&self) -> u64 {
        self.clip_segments().iter().map(TimeRange::len_ms).sum()
    }

    /// Share of the clip that matched, in 0..=1.
    #[must_use]
    pub fn cover_ratio(&self) -> f32 {
        if self.clip_ms == 0 {
            return 0.0;
        }
        (self.covered_ms() as f32 / self.clip_ms as f32).clamp(0.0, 1.0)
    }

    /// Part of the clip with no matching audio.
    #[must_use]
    pub fn uncovered_ms(&self) -> u64 {
        self.clip_ms.saturating_sub(self.covered_ms())
    }

    /// True when the source holds the whole clip for practical purposes.
    ///
    /// Boundary walking can leave a fraction of a second at the cut points, and a
    /// re-encode can shift the edges. A pair counts as fully contained only when at
    /// least 98% of the clip matched and at most five seconds are unaccounted for:
    /// both the relative and the absolute cap have to hold, because 2% of a small
    /// clip is noise while five seconds of a long clip is unique content. Anything
    /// short of that stays in manual review instead of being called safe to delete.
    #[must_use]
    pub fn is_fully_contained(&self) -> bool {
        if self.clip_ms == 0 {
            return false;
        }
        let covered = u128::from(self.covered_ms());
        let total = u128::from(self.clip_ms);
        covered * 100 >= total * 98 && self.uncovered_ms() <= 5_000
    }

    /// Computes the credibility of this pair being a duplicate, with every
    /// intermediate reason kept for the UI.
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn credibility(&self, duration_a: u64, duration_b: u64) -> Credibility {
        self.credibility_with_stats(duration_a, duration_b, None, None)
    }

    /// Computes credibility with the files' fingerprint counters. The counters let
    /// the explanation distinguish "scanned, but this pair had no matching AI/visual
    /// evidence" from "this file has no usable AI/visual data at all".
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn credibility_with_stats(
        &self,
        duration_a: u64,
        duration_b: u64,
        stat_a: Option<&cs_store::FingerprintStat>,
        stat_b: Option<&cs_store::FingerprintStat>,
    ) -> Credibility {
        let (clip_duration, source_duration) = match self.clip_is {
            cs_core::Side::A => (duration_a, duration_b),
            cs_core::Side::B => (duration_b, duration_a),
        };
        let (shorter, longer) = if duration_a <= duration_b {
            (duration_a, duration_b)
        } else {
            (duration_b, duration_a)
        };
        let duration_strength = if longer > 0 {
            (shorter as f32 / longer as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let mut items: Vec<CredibilityItem> = Vec::with_capacity(5);
        let mut active_weight = 0.0_f32;

        items.push(CredibilityItem {
            label: "时长一致",
            evidence: format!("较短 ÷ 较长 = {:.1}%", duration_strength * 100.0),
            strength_pct: Some(duration_strength * 100.0),
            weight_pct: CRED_W_DURATION,
            contribution_pct: 0.0,
        });
        active_weight += CRED_W_DURATION / 100.0;

        let aligned = self.algorithms.contains(cs_core::AlgorithmFlags::AUDIO)
            || self.algorithms.contains(cs_core::AlgorithmFlags::AI);
        if aligned {
            let clip_cov = timeline_coverage(&self.clip_segments(), clip_duration);
            let source_cov = timeline_coverage(&self.segments, source_duration);
            let cov = clip_cov.min(source_cov);
            items.push(CredibilityItem {
                label: "双侧覆盖",
                evidence: format!(
                    "片段侧 {:.1}% / 源侧 {:.1}%，取较弱一侧 {:.1}%",
                    clip_cov * 100.0,
                    source_cov * 100.0,
                    cov * 100.0
                ),
                strength_pct: Some(cov * 100.0),
                weight_pct: CRED_W_COVERAGE,
                contribution_pct: 0.0,
            });
            active_weight += CRED_W_COVERAGE / 100.0;
        } else {
            items.push(CredibilityItem {
                label: "双侧覆盖",
                evidence: "仅画面抽样判定，没有时间对齐区间（未计入）".to_owned(),
                strength_pct: None,
                weight_pct: CRED_W_COVERAGE,
                contribution_pct: 0.0,
            });
        }

        let mut support = 0u8;
        let audio_strength = self
            .audio_score
            .filter(|s| *s > 0.0)
            .map(|raw| ((raw.clamp(0.0, 1.0) - 0.5) / 0.5).clamp(0.0, 1.0));
        if let Some(raw) = self.audio_score.filter(|s| *s > 0.0) {
            let strength = audio_strength.unwrap_or(0.0);
            support += 1;
            items.push(CredibilityItem {
                label: "音频证据",
                evidence: format!(
                    "位一致率 {:.1}%，按 50% 随机基线换算强度 {:.1}%",
                    raw.clamp(0.0, 1.0) * 100.0,
                    strength * 100.0
                ),
                strength_pct: Some(strength * 100.0),
                weight_pct: CRED_W_AUDIO,
                contribution_pct: 0.0,
            });
            active_weight += CRED_W_AUDIO / 100.0;
        } else {
            let both_have_audio =
                matches!((stat_a, stat_b), (Some(a), Some(b)) if a.words > 0 && b.words > 0);
            let evidence = if both_have_audio {
                "两份文件都有音频指纹，但这份配对没有达到门槛的音频对齐（不计分，也不扣分）"
            } else if stat_a.is_some() && stat_b.is_some() {
                "至少一份文件没有可用的音频指纹（未计入）"
            } else {
                "没有可用的音频对齐证据（未计入）"
            };
            items.push(CredibilityItem {
                label: "音频证据",
                evidence: evidence.to_owned(),
                strength_pct: None,
                weight_pct: CRED_W_AUDIO,
                contribution_pct: 0.0,
            });
        }

        if self.visual_score > 0.0 {
            let visual = self.visual_score.clamp(0.0, 1.0);
            let note = if visual >= CRED_VISUAL_SUPPORT_FLOOR {
                format!(
                    "抽样帧一致 {:.1}%，换算强度 {:.1}%",
                    visual * 100.0,
                    visual * 100.0
                )
            } else {
                format!(
                    "抽样帧一致 {:.1}%，低于 {:.0}% 重复门槛，仅作弱印证",
                    visual * 100.0,
                    CRED_VISUAL_SUPPORT_FLOOR * 100.0
                )
            };
            if visual >= CRED_VISUAL_SUPPORT_FLOOR {
                support += 1;
            }
            items.push(CredibilityItem {
                label: "画面证据",
                evidence: note,
                strength_pct: Some(visual * 100.0),
                weight_pct: CRED_W_VISUAL,
                contribution_pct: 0.0,
            });
            active_weight += CRED_W_VISUAL / 100.0;
        } else {
            let both_sampled =
                matches!((stat_a, stat_b), (Some(a), Some(b)) if a.samples > 0 && b.samples > 0);
            let evidence = if both_sampled {
                "两份文件都有抽样画面，但这份配对的抽样帧没有达到一致门槛（不计分，也不扣分）"
            } else if stat_a.is_some() && stat_b.is_some() {
                "至少一份文件没有可用的抽样画面（未计入）"
            } else {
                "未检测到抽样帧一致（未计入）"
            };
            items.push(CredibilityItem {
                label: "画面证据",
                evidence: evidence.to_owned(),
                strength_pct: None,
                weight_pct: CRED_W_VISUAL,
                contribution_pct: 0.0,
            });
        }

        if let Some(raw) = self.ai_score.filter(|s| *s > 0.0) {
            let strength = raw.clamp(0.0, 1.0);
            support += 1;
            items.push(CredibilityItem {
                label: "AI 嵌入",
                evidence: format!(
                    "命中嵌入余弦 {:.1}%，强度 {:.1}%",
                    raw * 100.0,
                    strength * 100.0
                ),
                strength_pct: Some(strength * 100.0),
                weight_pct: CRED_W_AI,
                contribution_pct: 0.0,
            });
            active_weight += CRED_W_AI / 100.0;
        } else {
            let both_embedded = matches!((stat_a, stat_b), (Some(a), Some(b)) if a.dense_frames > 0 && b.dense_frames > 0);
            let evidence = if both_embedded {
                "两份文件都已扫描 AI 数据，但这份配对没有达到门槛的 AI 画面命中（不计分，也不扣分）"
            } else if stat_a.is_some() && stat_b.is_some() {
                "至少一份文件还没有可用的 AI 嵌入数据（未计入）"
            } else {
                "未检测到 AI 嵌入印证（未计入）"
            };
            items.push(CredibilityItem {
                label: "AI 嵌入",
                evidence: evidence.to_owned(),
                strength_pct: None,
                weight_pct: CRED_W_AI,
                contribution_pct: 0.0,
            });
        }

        let mut weighted_sum = 0.0_f32;
        for item in &items {
            if let Some(strength) = item.strength_pct {
                weighted_sum += (item.weight_pct / 100.0) * (strength / 100.0);
            }
        }
        let base_pct = if active_weight > 0.0 {
            (weighted_sum / active_weight * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        };
        for item in &mut items {
            item.contribution_pct = item.strength_pct.map_or(0.0, |strength| {
                (item.weight_pct / 100.0) * (strength / 100.0) / active_weight * 100.0
            });
        }
        let bonus_pct = match support {
            2 => 3.0,
            n if n >= 3 => 5.0,
            _ => 0.0,
        };
        let ceiling_pct = match support {
            0 => 60.0,
            1 => CRED_SINGLE_CHANNEL_CAP,
            _ => 100.0,
        };
        let score_pct = (base_pct + bonus_pct).clamp(0.0, ceiling_pct);
        Credibility {
            score_pct,
            base_pct,
            bonus_pct,
            ceiling_pct,
            active_weight_pct: active_weight * 100.0,
            support_channels: support,
            items,
        }
    }
}

/// The whole interface library projection.
#[derive(Clone, Debug, Default)]
pub struct LibraryView {
    /// Files keyed by identity.
    pub files: BTreeMap<FileId, FileEntry>,
    /// Groups keyed by group number.
    pub groups: BTreeMap<u32, GroupView>,
    /// Pairs, one entry per unordered pair.
    pub pairs: Vec<PairView>,
    /// Number of rows the database holds, including files the filter hides.
    pub total_files: usize,
    /// Number of pairs the database holds.
    pub total_pairs: usize,
    /// Bytes that deleting every copy would free.
    pub reclaimable_bytes: u64,
    /// Groups that belong on the duplicate page.
    ///
    /// Computed once when the projection is built. Deriving it on demand rebuilt a
    /// `HashSet` of every pair and walked every group on each repaint, which put tens of
    /// thousands of hashes on the frame path of a large library.
    duplicate_groups: Vec<u32>,
    /// Groups that belong on the similar page: purely similar, without any
    /// full-length duplicate pair. See [LibraryView::compute_similar_groups].
    similar_groups: Vec<u32>,
    /// Clip pairs whose source contains the whole clip.
    clip_contained: usize,
    /// Clip pairs with unmatched content that need manual review.
    clip_partial: usize,
}

impl LibraryView {
    /// Builds the projection from a freshly loaded library.
    #[must_use]
    pub fn build(lib: &FullLibrary) -> Self {
        let mut files: BTreeMap<FileId, FileEntry> = BTreeMap::new();
        for row in &lib.library.files {
            let stat = lib.stats.get(&row.id).cloned().unwrap_or_default();
            files.insert(
                row.id,
                FileEntry {
                    id: row.id,
                    path: row.path.clone(),
                    size: row.size,
                    duration_ms: row.duration_ms.unwrap_or(0),
                    resolution: match (row.width, row.height) {
                        (Some(w), Some(h)) => Some((w, h)),
                        _ => None,
                    },
                    codec: row.codec.clone().unwrap_or_default(),
                    status: row.status,
                    stat,
                },
            );
        }

        let pairs: Vec<PairView> = lib
            .library
            .pairs
            .iter()
            .map(|p| {
                let clip_id = match p.clip_is {
                    cs_core::Side::A => p.a,
                    cs_core::Side::B => p.b,
                };
                PairView {
                    a: p.a,
                    b: p.b,
                    kind: p.kind,
                    clip_is: p.clip_is,
                    offset_ms: p.offset_ms,
                    // Missing rows (deleted files still referenced by a stale pair)
                    // have no duration; the card shows 0% rather than guessing.
                    clip_ms: files.get(&clip_id).map_or(0, |entry| entry.duration_ms),
                    segments: p.segments.clone(),
                    clip_ranges: p.clip_segments.clone(),
                    visual_score: p.evidence.visual_score,
                    audio_score: p.evidence.audio_score,
                    ai_score: p.evidence.ai_score,
                    algorithms: p.evidence.algorithms,
                }
            })
            .collect();

        // Scores are only stored per pair, so a member's score is the best score of
        // any pair connecting it to the group's source. That is exactly what the
        // report quotes, and it avoids inventing an aggregate the pipeline never
        // computed.
        let mut score_of: HashMap<(FileId, FileId), f32> = HashMap::new();
        for p in &pairs {
            let best = p.best_score();
            for (x, y) in [(p.a, p.b), (p.b, p.a)] {
                let slot = score_of.entry((x, y)).or_insert(0.0);
                if best > *slot {
                    *slot = best;
                }
            }
        }

        // The groups table records role and offset but not the shared intervals, so
        // the intervals are recovered from the pairs. Doing it here rather than in the
        // store keeps the schema unchanged and gives the same numbers the clip page
        // reports, because both read the same pair rows.
        let mut shared_of: HashMap<(FileId, FileId), Vec<TimeRange>> = HashMap::new();
        for p in &lib.library.pairs {
            if !p.kind.is_containment() {
                continue;
            }
            let (clip, source) = (p.clip_id(), p.source_id());
            shared_of.insert((clip, source), p.segments.clone());
            shared_of.insert((source, clip), p.segments.clone());
        }

        let pair_lookup: HashMap<(FileId, FileId), &PairView> = pairs
            .iter()
            .map(|p| ((p.a.min(p.b), p.a.max(p.b)), p))
            .collect();
        let mut groups: BTreeMap<u32, GroupView> = BTreeMap::new();
        let mut reclaimable_total = 0u64;
        for g in &lib.library.groups {
            let members: Vec<MemberView> =
                g.members
                    .iter()
                    .filter_map(|m| {
                        let entry = files.get(&m.file)?.clone();
                        let credibility = if m.file == g.source {
                            None
                        } else {
                            pair_lookup
                                .get(&(m.file.min(g.source), m.file.max(g.source)))
                                .and_then(|p| {
                                    let a = files.get(&p.a)?;
                                    let b = files.get(&p.b)?;
                                    Some(p.credibility_with_stats(
                                        a.duration_ms,
                                        b.duration_ms,
                                        Some(&a.stat),
                                        Some(&b.stat),
                                    ))
                                })
                        };
                        Some(MemberView {
                            score: score_of.get(&(m.file, g.source)).copied().unwrap_or_else(
                                || score_of.get(&(g.source, m.file)).copied().unwrap_or(0.0),
                            ),
                            entry,
                            role: m.role,
                            offset_ms: m.offset_ms,
                            shared: shared_of
                                .get(&(m.file, g.source))
                                .cloned()
                                .unwrap_or_default(),
                            credibility,
                        })
                    })
                    .collect();
            let member_ids: HashSet<FileId> = members.iter().map(|m| m.entry.id).collect();
            let display_kind = display_kind(g.kind, &member_ids, &pairs);
            // Similar videos are review leads, not safe deletions. They must not be
            // presented as reclaimable space anywhere in the window.
            let reclaimable: u64 = if display_kind == RelationKind::Similar {
                0
            } else {
                members
                    .iter()
                    .filter(|m| m.entry.id != g.source)
                    .map(|m| m.entry.size)
                    .sum()
            };
            reclaimable_total += reclaimable;
            groups.insert(
                g.id,
                GroupView {
                    id: g.id,
                    kind: g.kind,
                    display_kind,
                    source: g.source,
                    members,
                    reclaimable_bytes: reclaimable,
                    expanded: true,
                },
            );
        }

        let mut clip_contained = 0usize;
        let mut clip_partial = 0usize;
        for p in &pairs {
            if p.kind == RelationKind::SubClip {
                if p.is_fully_contained() {
                    clip_contained += 1;
                } else {
                    clip_partial += 1;
                }
            }
        }
        let mut view = Self {
            total_files: files.len(),
            total_pairs: pairs.len(),
            files,
            groups,
            pairs,
            reclaimable_bytes: reclaimable_total,
            duplicate_groups: Vec::new(),
            similar_groups: Vec::new(),
            clip_contained,
            clip_partial,
        };
        view.duplicate_groups = view.compute_duplicate_groups();
        view.similar_groups = view.compute_similar_groups();
        view
    }

    /// True when there is nothing to show.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Number of entries a page lists, used for the counts on the navigation rail.
    ///
    /// Counting the unfiltered library rather than the filtered one is deliberate:
    /// the rail is a map of what the database holds, and a count that dropped to zero
    /// because of a search term would read as data loss.
    #[must_use]
    pub fn count_for(&self, page: Page) -> usize {
        match page {
            // Duplicate groups are counted the way they are listed, which is decided
            // by their pairs rather than by the single kind the clusterer stored.
            Page::Duplicates => self.duplicate_group_count(),
            // Similar is a group page as well: exact duplicates used to appear here
            // when no "similar" group existed, because the clusterer never emits the
            // Similar kind for a panel it cannot tell apart from an exact copy.
            Page::Similar => self.similar_group_count(),
            // Clip entries are pairs: one source can contain several unrelated
            // excerpts and each deserves its own comparison card.
            Page::Clips => self.clip_contained + self.clip_partial,
            Page::Tasks => self.total_files,
            Page::History | Page::Settings => 0,
        }
    }

    /// Number of clip comparisons in each category: fully contained, then
    /// partial (needs review). Cached at build time; the counts must never walk
    /// every pair on the frame path twice.
    #[must_use]
    pub fn clip_counts(&self) -> (usize, usize) {
        (self.clip_contained, self.clip_partial)
    }

    /// True when the pair is a full length duplicate rather than an excerpt.
    #[must_use]
    pub fn is_duplicate_pair(kind: RelationKind) -> bool {
        matches!(
            kind,
            RelationKind::Identical
                | RelationKind::SameContent
                | RelationKind::Flipped
                | RelationKind::Cropped
        )
    }

    /// Groups that hold at least one full length duplicate.
    ///
    /// The clusterer stores one kind per group, and a set that contains both whole
    /// copies and an excerpt of them is typed as containment. Reading only that kind
    /// would hide the copies entirely, so the pairs are consulted instead: a group
    /// belongs on the duplicate page when any two of its members are full length
    /// copies of each other.
    fn compute_duplicate_groups(&self) -> Vec<u32> {
        let dup: HashSet<(FileId, FileId)> = self
            .pairs
            .iter()
            .filter(|p| Self::is_duplicate_pair(p.kind))
            .map(|p| (p.a.min(p.b), p.a.max(p.b)))
            .collect();
        self.groups
            .values()
            .filter(|g| {
                if Self::is_duplicate_pair(g.kind) {
                    return true;
                }
                let ids: Vec<FileId> = g.members.iter().map(|m| m.entry.id).collect();
                ids.iter().enumerate().any(|(i, a)| {
                    ids.iter()
                        .skip(i + 1)
                        .any(|b| dup.contains(&((*a).min(*b), (*a).max(*b))))
                })
            })
            .map(|g| g.id)
            .collect()
    }

    /// Groups that belong on the similar page.
    ///
    /// A group that holds a full-length duplicate pair is an exact duplicate set even
    /// when its dominant kind says otherwise, and must not appear here as well: that
    /// overlap is what put identical copies in 相似视频. Only a group whose recorded
    /// kind is plain similarity and which has no duplicate pair qualifies.
    fn compute_similar_groups(&self) -> Vec<u32> {
        let dup: HashSet<u32> = self.duplicate_groups.iter().copied().collect();
        self.groups
            .values()
            .filter(|g| g.kind == RelationKind::Similar && !dup.contains(&g.id))
            .filter(|g| {
                // A group with a containment pair is a clip set, not a similarity set:
                // the same overlap that put copies here also let excerpts in through
                // the old dominant-kind filter.
                let ids: HashSet<FileId> = g.members.iter().map(|m| m.entry.id).collect();
                !self
                    .pairs
                    .iter()
                    .any(|p| p.kind.is_containment() && ids.contains(&p.a) && ids.contains(&p.b))
            })
            .map(|g| g.id)
            .collect()
    }

    /// Groups that belong on the duplicate page, in group order.
    #[must_use]
    pub fn duplicate_group_ids(&self) -> &[u32] {
        &self.duplicate_groups
    }

    /// Groups that belong on the similar page, in group order.
    #[must_use]
    pub fn similar_group_ids(&self) -> &[u32] {
        &self.similar_groups
    }

    fn duplicate_group_count(&self) -> usize {
        self.duplicate_groups.len()
    }

    fn similar_group_count(&self) -> usize {
        self.similar_groups.len()
    }

    /// Files on a page, filtered, as a flat list.
    #[must_use]
    pub fn files_for(&self, filter: &Filter, sort: SortKey) -> Vec<FileEntry> {
        let mut out: Vec<FileEntry> = self
            .files
            .values()
            .filter(|e| filter.accepts_row(e))
            .cloned()
            .collect();
        sort_entries(&mut out, sort);
        out
    }

    /// Groups on a page, filtered, sorted by best score or size.
    #[must_use]
    pub fn groups_for(&self, page: Page, filter: &Filter, sort: SortKey) -> Vec<GroupView> {
        let kinds = page.kinds();
        let selected: Vec<&GroupView> = match page {
            // Both lists are computed once at build time; deriving them here rebuilt a
            // HashSet of every pair on each repaint.
            Page::Duplicates => self
                .duplicate_groups
                .iter()
                .filter_map(|id| self.groups.get(id))
                .collect(),
            Page::Similar => self
                .similar_groups
                .iter()
                .filter_map(|id| self.groups.get(id))
                .collect(),
            _ => self
                .groups
                .values()
                .filter(|g| kinds.contains(&g.kind))
                .collect(),
        };
        let mut out: Vec<GroupView> = selected
            .into_iter()
            .map(|g| {
                let mut g = g.clone();
                g.members.retain(|m| filter.accepts_row(&m.entry));
                sort_members(&mut g.members, sort);
                g
            })
            .filter(|g| g.members.len() >= 2)
            .collect();
        match sort {
            SortKey::Size => out.sort_by(|a, b| {
                b.reclaimable_bytes
                    .cmp(&a.reclaimable_bytes)
                    .then(a.id.cmp(&b.id))
            }),
            SortKey::Name => out.sort_by(|a, b| {
                let an = a.members.first().map_or(String::new(), |m| m.entry.name());
                let bn = b.members.first().map_or(String::new(), |m| m.entry.name());
                an.cmp(&bn).then(a.id.cmp(&b.id))
            }),
            SortKey::Duration => out.sort_by(|a, b| {
                let ad = a.members.first().map_or(0, |m| m.entry.duration_ms);
                let bd = b.members.first().map_or(0, |m| m.entry.duration_ms);
                bd.cmp(&ad).then(a.id.cmp(&b.id))
            }),
            SortKey::Similarity => out.sort_by(|a, b| {
                // Duplicate cards sort by their displayed credibility; Similar cards
                // keep sorting by similarity degree, which is their displayed metric.
                let left = if a.is_similar() {
                    a.degree()
                } else {
                    a.credibility().unwrap_or_else(|| a.degree())
                };
                let right = if b.is_similar() {
                    b.degree()
                } else {
                    b.credibility().unwrap_or_else(|| b.degree())
                };
                right
                    .partial_cmp(&left)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then(a.id.cmp(&b.id))
            }),
        }
        out
    }

    /// Pairs on a page, filtered and sorted.
    ///
    /// The sort key means the same thing here as on the group pages, with one
    /// mapping that is worth stating: "duration" orders by shared length, because on
    /// the clip page the interesting number is how much of the clip matched, not how
    /// long the file is.
    #[must_use]
    pub fn pairs_for(&self, page: Page, filter: &Filter, sort: SortKey) -> Vec<PairView> {
        let kinds = page.kinds();
        let mut out: Vec<PairView> = self
            .pairs
            .iter()
            .filter(|p| kinds.contains(&p.kind))
            .filter(|p| {
                let a_ok = self.files.get(&p.a).is_none_or(|e| filter.accepts_row(e));
                let b_ok = self.files.get(&p.b).is_none_or(|e| filter.accepts_row(e));
                a_ok && b_ok
            })
            .cloned()
            .collect();
        let name_of = |id: FileId| {
            self.files
                .get(&id)
                .map_or_else(String::new, FileEntry::name)
        };
        match sort {
            SortKey::Duration => out.sort_by(|x, y| {
                y.shared_ms()
                    .cmp(&x.shared_ms())
                    .then(x.a.cmp(&y.a))
                    .then(x.b.cmp(&y.b))
            }),
            SortKey::Size => out.sort_by(|x, y| {
                let size = |p: &PairView| {
                    self.files.get(&p.a).map_or(0, |e| e.size)
                        + self.files.get(&p.b).map_or(0, |e| e.size)
                };
                size(y).cmp(&size(x)).then(x.a.cmp(&y.a))
            }),
            SortKey::Similarity => out.sort_by(|x, y| {
                y.best_score()
                    .partial_cmp(&x.best_score())
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then(x.a.cmp(&y.a))
            }),
            SortKey::Name => out.sort_by(|x, y| {
                name_of(x.a)
                    .cmp(&name_of(y.a))
                    .then(name_of(x.b).cmp(&name_of(y.b)))
            }),
        }
        out
    }

    /// Files that take part in any pair on the given page.
    #[must_use]
    pub fn involved_in(&self, page: Page) -> Vec<FileEntry> {
        let mut seen: HashSet<FileId> = HashSet::new();
        for p in self.pairs_for(page, &Filter::default(), SortKey::default()) {
            seen.insert(p.a);
            seen.insert(p.b);
        }
        let mut out: Vec<FileEntry> = seen
            .into_iter()
            .filter_map(|id| self.files.get(&id).cloned())
            .collect();
        out.sort_by(|a, b| b.duration_ms.cmp(&a.duration_ms).then(a.path.cmp(&b.path)));
        out
    }
}

/// Applies the file filter to an already projected entry.
impl Filter {
    /// True when a projected file passes the filter.
    #[must_use]
    pub fn accepts_row(&self, entry: &FileEntry) -> bool {
        if self.hide_failed && entry.status == FileStatus::DecodeFailed {
            return false;
        }
        if self.require_audio && entry.stat.words == 0 {
            return false;
        }
        let secs = entry.duration_ms as f64 / 1000.0;
        if self.min_secs > 0.0 && secs < self.min_secs {
            return false;
        }
        if self.max_secs > 0.0 && secs > self.max_secs {
            return false;
        }
        let query = self.query.trim().to_lowercase();
        if query.is_empty() {
            return true;
        }
        entry.name().to_lowercase().contains(&query)
            || entry.folder().to_lowercase().contains(&query)
    }
}

fn sort_entries(entries: &mut [FileEntry], sort: SortKey) {
    match sort {
        SortKey::Duration => entries.sort_by(|a, b| {
            b.duration_ms
                .cmp(&a.duration_ms)
                .then_with(|| a.path.cmp(&b.path))
        }),
        SortKey::Size => {
            entries.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.path.cmp(&b.path)));
        }
        SortKey::Name => entries.sort_by(|a, b| a.path.cmp(&b.path)),
        SortKey::Similarity => entries.sort_by(|a, b| a.path.cmp(&b.path)),
    }
}

/// Chooses the relation a group card is labelled with.
///
/// Priority: a full-length duplicate pair is what a duplicate page is about, so it
/// wins over the stored dominant kind; containment comes next; the stored kind is
/// the fallback. The pairs inside the group are counted rather than read from the
/// group row because one group can hold copies and excerpts at once.
fn display_kind(
    recorded: RelationKind,
    members: &HashSet<FileId>,
    pairs: &[PairView],
) -> RelationKind {
    let mut dup: HashMap<RelationKind, usize> = HashMap::new();
    let mut containment = 0usize;
    for p in pairs {
        if members.contains(&p.a) && members.contains(&p.b) && p.a != p.b {
            if LibraryView::is_duplicate_pair(p.kind) {
                *dup.entry(p.kind).or_insert(0) += 1;
            } else if p.kind.is_containment() {
                containment += 1;
            }
        }
    }
    let best_dup = [
        RelationKind::Identical,
        RelationKind::SameContent,
        RelationKind::Flipped,
        RelationKind::Cropped,
    ]
    .into_iter()
    .max_by_key(|k| dup.get(k).copied().unwrap_or(0))
    .filter(|k| dup.get(k).copied().unwrap_or(0) > 0);
    if let Some(kind) = best_dup {
        return kind;
    }
    if containment > 0 {
        return RelationKind::SubClip;
    }
    recorded
}

fn sort_members(members: &mut [MemberView], sort: SortKey) {
    // The source always sorts first: it is the file the others were derived from and
    // the one the user keeps, so burying it under a duration sort would invert the
    // meaning of the group.
    match sort {
        SortKey::Duration => members.sort_by(|a, b| {
            b.entry
                .duration_ms
                .cmp(&a.entry.duration_ms)
                .then_with(|| a.entry.path.cmp(&b.entry.path))
        }),
        SortKey::Size => {
            members.sort_by(|a, b| {
                b.entry
                    .size
                    .cmp(&a.entry.size)
                    .then_with(|| a.entry.path.cmp(&b.entry.path))
            });
        }
        SortKey::Similarity => members.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.entry.path.cmp(&b.entry.path))
        }),
        SortKey::Name => members.sort_by(|a, b| a.entry.path.cmp(&b.entry.path)),
    }
    members.sort_by_key(|m| m.role != MemberRole::Source);
}

/// Formats milliseconds as H:MM:SS, dropping the hours when they are zero.
#[must_use]
pub fn format_clock(ms: u64) -> String {
    let total = ms / 1000;
    let s = total % 60;
    let m = (total / 60) % 60;
    let h = total / 3600;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Formats milliseconds as M:SS.mmm, used for clip offsets where a second of error
/// is visible.
#[must_use]
pub fn format_clock_precise(ms: u64) -> String {
    let total = ms / 1000;
    let milli = ms % 1000;
    let s = total % 60;
    let m = (total / 60) % 60;
    let h = total / 3600;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}.{milli:03}")
    } else {
        format!("{m}:{s:02}.{milli:03}")
    }
}

/// Formats a byte count with a binary unit.
#[must_use]
pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.2} {}", UNITS[unit])
    }
}

/// Formats a duration with the largest useful unit.
///
/// A remaining-time estimate used to be printed with raw seconds ("剩余 6369s"),
/// which is unreadable once a scan runs for hours. Minutes and hours are folded
/// here so every caller renders the same text: 42s, 1m30s, 1h06m.
#[must_use]
pub fn format_duration(d: std::time::Duration) -> String {
    let secs = d.as_secs();
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m{:02}s", secs / 60, secs % 60)
    } else {
        let hours = secs / 3600;
        let minutes = (secs % 3600) / 60;
        let rest = secs % 60;
        if rest == 0 {
            format!("{hours}h{minutes:02}m")
        } else {
            format!("{hours}h{minutes:02}m{rest:02}s")
        }
    }
}

/// Formats a score in 0..=1 as a percentage.
#[must_use]
pub fn format_percent(score: f32) -> String {
    format!("{:.1}%", score.clamp(0.0, 1.0) * 100.0)
}

/// Shortens a folder path for a table cell, keeping the tail.
#[must_use]
pub fn shorten_path(path: &Path, max_chars: usize) -> String {
    let text = path.display().to_string();
    if text.chars().count() <= max_chars {
        return text;
    }
    let tail: String = text
        .chars()
        .rev()
        .take(max_chars.saturating_sub(1))
        .collect();
    format!("…{}", tail.chars().rev().collect::<String>())
}

#[cfg(test)]
mod tests {
    use super::*;
    use cs_core::{Group, GroupMember, MatchEvidence, PairMatch, Side};

    fn entry(id: u64, name: &str, secs: u64, size: u64) -> FileEntry {
        FileEntry {
            id: FileId(id),
            path: PathBuf::from(name),
            size,
            duration_ms: secs * 1000,
            resolution: Some((1920, 1080)),
            codec: "h264".into(),
            status: FileStatus::Ok,
            stat: FingerprintStat {
                samples: 5,
                words: 100,
                audio_state: Some("ok".into()),
                dense_frames: 10,
                dense_interval_ms: Some(5000),
            },
        }
    }

    fn member(id: u64, secs: u64, role: MemberRole) -> MemberView {
        MemberView {
            entry: entry(id, &format!("f{id}.mp4"), secs, secs * 1_000_000),
            role,
            offset_ms: None,
            shared: Vec::new(),
            score: 0.9,
            credibility: None,
        }
    }

    fn pair(a: u64, b: u64, kind: RelationKind) -> PairView {
        PairView {
            a: FileId(a),
            b: FileId(b),
            kind,
            clip_is: Side::B,
            offset_ms: 0,
            clip_ms: 1000,
            segments: vec![TimeRange::new(0, 1000)],
            clip_ranges: Vec::new(),
            visual_score: 0.9,
            audio_score: None,
            ai_score: None,
            algorithms: cs_core::AlgorithmFlags::PDQ,
        }
    }

    #[test]
    fn group_degree_is_the_average_of_non_source_members() {
        let mut source = member(1, 600, MemberRole::Source);
        source.score = 0.0;
        let mut strong = member(2, 600, MemberRole::Copy);
        strong.score = 0.96;
        let mut weaker = member(3, 590, MemberRole::Copy);
        weaker.score = 0.84;
        let group = GroupView {
            id: 1,
            kind: RelationKind::SameContent,
            display_kind: RelationKind::SameContent,
            source: FileId(1),
            members: vec![source, strong, weaker],
            reclaimable_bytes: 0,
            expanded: true,
        };
        assert!((group.best_score() - 0.96).abs() < 1e-6);
        assert!(
            (group.degree() - 0.90).abs() < 1e-5,
            "degree should show the average 90%, got {}",
            group.degree()
        );
    }

    #[test]
    fn credibility_weights_available_evidence_and_caps_single_channel() {
        let mut p = pair(1, 2, RelationKind::SameContent);
        p.clip_is = Side::A;
        p.clip_ms = 100_000;
        p.segments = vec![TimeRange::new(0, 100_000)];
        p.clip_ranges = vec![TimeRange::new(0, 100_000)];
        p.visual_score = 0.0;
        p.audio_score = Some(0.94);
        p.ai_score = None;
        p.algorithms = cs_core::AlgorithmFlags::AUDIO;
        let c = p.credibility(100_000, 100_000);
        // Duration 100, coverage 100, audio normalized (0.94 - 0.5) / 0.5 = 88.
        // (15*1 + 25*1 + 25*0.88) / 65 = 95.3846, then single-channel cap 95.
        assert!((c.base_pct - 95.3846).abs() < 0.05, "base {}", c.base_pct);
        assert_eq!(c.support_channels, 1);
        assert!(c.bonus_pct.abs() < 1e-6);
        assert!((c.ceiling_pct - 95.0).abs() < 1e-4);
        assert!(c.was_capped());
        assert!((c.score_pct - 95.0).abs() < 0.01);
        assert!((c.active_weight_pct - 65.0).abs() < 0.01);
        let summed: f32 = c.items.iter().map(|i| i.contribution_pct).sum();
        assert!(
            (summed - c.base_pct).abs() < 0.05,
            "reported contributions must add up to the displayed weighted score"
        );
        let visual = c.items.iter().find(|i| i.label == "画面证据").unwrap();
        assert!(visual.strength_pct.is_none());
        let audio = c.items.iter().find(|i| i.label == "音频证据").unwrap();
        assert!(audio.evidence.contains("94.0%"));
        assert!(audio.evidence.contains("88.0%"));
    }

    #[test]
    fn credibility_rewards_audio_and_visual_corroboration() {
        let mut p = pair(1, 2, RelationKind::SameContent);
        p.clip_is = Side::A;
        p.clip_ms = 100_000;
        p.segments = vec![TimeRange::new(0, 100_000)];
        p.clip_ranges = vec![TimeRange::new(0, 100_000)];
        p.visual_score = 0.9;
        p.audio_score = Some(0.94);
        p.ai_score = None;
        p.algorithms = cs_core::AlgorithmFlags::AUDIO.with(cs_core::AlgorithmFlags::PDQ);
        let c = p.credibility(100_000, 100_000);
        // (15*1 + 25*1 + 25*0.88 + 20*0.90) / 85 = 94.1176; +3 corroboration.
        assert!((c.base_pct - 94.1176).abs() < 0.05, "base {}", c.base_pct);
        assert_eq!(c.support_channels, 2);
        assert!((c.bonus_pct - 3.0).abs() < 1e-6);
        assert!(!c.was_capped());
        assert!(
            (c.score_pct - 97.1176).abs() < 0.05,
            "score {}",
            c.score_pct
        );
    }

    #[test]
    fn a_much_shorter_heavily_uncovered_file_has_low_credibility() {
        let mut p = pair(1, 2, RelationKind::SameContent);
        p.clip_is = Side::A;
        p.clip_ms = 30_000;
        p.segments = vec![TimeRange::new(0, 30_000)];
        p.clip_ranges = vec![TimeRange::new(0, 30_000)];
        p.visual_score = 0.0;
        p.audio_score = Some(0.95);
        p.ai_score = None;
        p.algorithms = cs_core::AlgorithmFlags::AUDIO;
        let c = p.credibility(30_000, 300_000);
        // Duration strength 10%, coverage takes the weaker source side 10%,
        // audio normalized (0.95 - 0.5)/0.5 = 90%.
        assert!((c.base_pct - 40.7692).abs() < 0.05, "base {}", c.base_pct);
        assert_eq!(c.support_channels, 1);
        assert!(c.score_pct < 50.0, "score {}", c.score_pct);
        let coverage = c.items.iter().find(|i| i.label == "双侧覆盖").unwrap();
        assert!(coverage.evidence.contains("片段侧 100.0%"));
        assert!(coverage.evidence.contains("源侧 10.0%"));
        assert!(coverage.evidence.contains("取较弱一侧 10.0%"));
    }

    #[test]
    fn credibility_ignores_unavailable_channels_instead_of_scoring_zero() {
        let mut p = pair(1, 2, RelationKind::Identical);
        p.visual_score = 0.8;
        p.audio_score = None;
        p.ai_score = None;
        p.algorithms = cs_core::AlgorithmFlags::PDQ;
        let c = p.credibility(5_000, 5_000);
        // Visual only: duration 15% at 100, visual 20% at 80, total active 35%.
        assert!((c.active_weight_pct - 35.0).abs() < 0.01);
        assert!((c.base_pct - 88.5714).abs() < 0.05, "base {}", c.base_pct);
        assert_eq!(c.support_channels, 1);
        assert!((c.score_pct - 88.5714).abs() < 0.05);
        for label in ["双侧覆盖", "音频证据", "AI 嵌入"] {
            let item = c.items.iter().find(|i| i.label == label).unwrap();
            assert!(item.strength_pct.is_none());
            assert!(item.contribution_pct.abs() < 1e-6);
            assert!(item.evidence.contains("未计入"));
        }
    }

    #[test]
    fn credibility_explains_scanned_but_unmatched_channels_without_claiming_no_data() {
        let mut p = pair(1, 2, RelationKind::SameContent);
        p.clip_is = Side::A;
        p.clip_ms = 100_000;
        p.segments = vec![TimeRange::new(0, 100_000)];
        p.clip_ranges = vec![TimeRange::new(0, 100_000)];
        p.visual_score = 0.0;
        p.audio_score = Some(0.94);
        p.ai_score = None;
        p.algorithms = cs_core::AlgorithmFlags::AUDIO;
        let scanned = cs_store::FingerprintStat {
            samples: 5,
            words: 100,
            audio_state: Some("ok".into()),
            dense_frames: 126,
            dense_interval_ms: Some(5000),
        };
        let c = p.credibility_with_stats(100_000, 100_000, Some(&scanned), Some(&scanned));
        let visual = c.items.iter().find(|i| i.label == "画面证据").unwrap();
        assert!(visual.strength_pct.is_none());
        assert!(
            visual.evidence.contains("两份文件都有抽样画面"),
            "{}",
            visual.evidence
        );
        assert!(
            visual.evidence.contains("没有达到一致门槛"),
            "{}",
            visual.evidence
        );
        let ai = c.items.iter().find(|i| i.label == "AI 嵌入").unwrap();
        assert!(ai.strength_pct.is_none());
        assert!(ai.evidence.contains("都已扫描 AI 数据"), "{}", ai.evidence);
        assert!(
            ai.evidence.contains("没有达到门槛的 AI 画面命中"),
            "{}",
            ai.evidence
        );
        // Same numeric result as before: absence of corroboration is not a zero score.
        assert!((c.score_pct - 95.0).abs() < 0.05, "score {}", c.score_pct);

        let empty = cs_store::FingerprintStat::default();
        let missing = p.credibility_with_stats(100_000, 100_000, Some(&empty), Some(&empty));
        assert!(missing
            .items
            .iter()
            .find(|i| i.label == "画面证据")
            .unwrap()
            .evidence
            .contains("至少一份文件没有可用的抽样画面"));
        assert!(missing
            .items
            .iter()
            .find(|i| i.label == "AI 嵌入")
            .unwrap()
            .evidence
            .contains("至少一份文件还没有可用的 AI 嵌入数据"));
    }

    #[test]
    fn clock_formatting_drops_empty_hours() {
        assert_eq!(format_clock(0), "0:00");
        assert_eq!(format_clock(59_000), "0:59");
        assert_eq!(format_clock(90_000), "1:30");
        assert_eq!(format_clock(3_723_000), "1:02:03");
        assert_eq!(format_clock_precise(100_038), "1:40.038");
    }

    #[test]
    fn byte_and_percent_formatting() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1024), "1.00 KiB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.00 MiB");
        assert_eq!(format_percent(0.9876), "98.8%");
        assert_eq!(format_percent(1.5), "100.0%");
    }

    #[test]
    fn the_filter_matches_name_and_folder() {
        let mut f = Filter::default();
        assert!(f.is_empty());
        let e = entry(1, r"D:\movies\clip.mp4", 10, 1000);
        f.query = "CLIP".into();
        assert!(f.accepts_row(&e));
        f.query = "movies".into();
        assert!(f.accepts_row(&e));
        f.query = "nothing".into();
        assert!(!f.accepts_row(&e));
    }

    #[test]
    fn the_filter_applies_duration_bounds() {
        let e = entry(1, "a.mp4", 120, 1000);
        let f = Filter {
            min_secs: 60.0,
            ..Filter::default()
        };
        assert!(f.accepts_row(&e));
        let f = Filter {
            min_secs: 180.0,
            ..Filter::default()
        };
        assert!(!f.accepts_row(&e));
        let f = Filter {
            max_secs: 60.0,
            ..Filter::default()
        };
        assert!(!f.accepts_row(&e));
    }

    #[test]
    fn the_filter_can_require_audio() {
        let mut e = entry(1, "a.mp4", 10, 1000);
        let f = Filter {
            require_audio: true,
            ..Filter::default()
        };
        assert!(f.accepts_row(&e));
        e.stat.words = 0;
        assert!(!f.accepts_row(&e));
    }

    #[test]
    fn duplicate_groups_are_selected_once_from_the_cached_ids() {
        // The page used to rebuild the duplicate set on every repaint. The cached list
        // must still hold exactly the groups whose pairs are full length duplicates, and
        // `groups_for` must read it rather than recomputing.
        let mut groups: BTreeMap<u32, GroupView> = BTreeMap::new();
        let clip = GroupView {
            id: 1,
            kind: RelationKind::SubClip,
            display_kind: RelationKind::SubClip,
            source: FileId(1),
            members: vec![
                member(1, 600, MemberRole::Source),
                member(2, 30, MemberRole::Clip),
            ],
            reclaimable_bytes: 0,
            expanded: false,
        };
        let copy = GroupView {
            id: 2,
            kind: RelationKind::SameContent,
            display_kind: RelationKind::SameContent,
            source: FileId(3),
            members: vec![
                member(3, 600, MemberRole::Source),
                member(4, 600, MemberRole::Copy),
            ],
            reclaimable_bytes: 0,
            expanded: false,
        };
        groups.insert(1, clip);
        groups.insert(2, copy);
        let view = LibraryView {
            groups,
            pairs: vec![pair(3, 4, RelationKind::SameContent)],
            ..LibraryView::default()
        };
        let mut view = view;
        view.duplicate_groups = view.compute_duplicate_groups();
        assert_eq!(view.duplicate_group_ids(), &[2]);
        let listed = view.groups_for(Page::Duplicates, &Filter::default(), SortKey::Duration);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, 2);
    }

    #[test]
    fn exact_duplicates_do_not_appear_on_the_similar_page() {
        let mut view = LibraryView {
            groups: {
                let mut m: BTreeMap<u32, GroupView> = BTreeMap::new();
                m.insert(
                    1,
                    GroupView {
                        id: 1,
                        kind: RelationKind::Similar,
                        display_kind: RelationKind::Similar,
                        source: FileId(1),
                        members: vec![
                            member(1, 600, MemberRole::Source),
                            member(2, 600, MemberRole::Copy),
                        ],
                        reclaimable_bytes: 0,
                        expanded: false,
                    },
                );
                m.insert(
                    2,
                    GroupView {
                        id: 2,
                        kind: RelationKind::Similar,
                        display_kind: RelationKind::Similar,
                        source: FileId(3),
                        members: vec![
                            member(3, 600, MemberRole::Source),
                            member(4, 590, MemberRole::Copy),
                        ],
                        reclaimable_bytes: 0,
                        expanded: false,
                    },
                );
                m
            },
            pairs: vec![
                pair(1, 2, RelationKind::SameContent),
                pair(3, 4, RelationKind::Similar),
            ],
            ..LibraryView::default()
        };
        view.duplicate_groups = view.compute_duplicate_groups();
        view.similar_groups = view.compute_similar_groups();
        assert_eq!(view.count_for(Page::Similar), 1);
        let listed = view.groups_for(Page::Similar, &Filter::default(), SortKey::Duration);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, 2);
        assert_eq!(view.count_for(Page::Duplicates), 1);
    }

    #[test]
    fn a_duplicate_set_is_labelled_with_its_exact_relation() {
        let mut view = LibraryView {
            groups: BTreeMap::new(),
            pairs: vec![
                pair(1, 2, RelationKind::SameContent),
                pair(1, 3, RelationKind::SubClip),
            ],
            ..LibraryView::default()
        };
        let ids: HashSet<FileId> = [FileId(1), FileId(2), FileId(3)].into_iter().collect();
        assert_eq!(
            display_kind(RelationKind::SubClip, &ids, &view.pairs),
            RelationKind::SameContent
        );
        // A pure clip set keeps its containment label.
        let ids: HashSet<FileId> = [FileId(1), FileId(3)].into_iter().collect();
        assert_eq!(
            display_kind(RelationKind::SubClip, &ids, &view.pairs),
            RelationKind::SubClip
        );
        view.pairs.clear();
    }

    #[test]
    fn the_source_always_sorts_first() {
        let mut members = vec![
            MemberView {
                entry: entry(1, "clip.mp4", 30, 100),
                role: MemberRole::Clip,
                offset_ms: Some(1000),
                shared: Vec::new(),
                score: 0.99,
                credibility: None,
            },
            MemberView {
                entry: entry(2, "source.mp4", 600, 10_000),
                role: MemberRole::Source,
                offset_ms: None,
                shared: Vec::new(),
                score: 0.0,
                credibility: None,
            },
        ];
        sort_members(&mut members, SortKey::Similarity);
        assert_eq!(members[0].role, MemberRole::Source);
    }

    #[test]
    fn pages_declare_their_relation_kinds() {
        assert!(Page::Clips.kinds().contains(&RelationKind::SubClip));
        assert!(Page::Duplicates.kinds().contains(&RelationKind::Identical));
        assert!(Page::Tasks.kinds().is_empty());
        assert!(Page::Clips.is_library());
        assert!(!Page::Settings.is_library());
    }

    #[test]
    fn the_detail_panel_is_shown_only_on_library_pages() {
        // A focused file used to keep the panel open everywhere; the page decides now.
        for page in Page::ALL {
            assert_eq!(
                page.shows_detail(),
                page.is_library(),
                "{:?} disagrees with the library set",
                page.label()
            );
        }
        assert!(!Page::Settings.shows_detail());
        assert!(!Page::Tasks.shows_detail());
        assert!(Page::Duplicates.shows_detail());
    }

    #[test]
    fn paths_are_shortened_from_the_head() {
        let p = Path::new(r"D:\a\very\long\folder\structure\file.mp4");
        let s = shorten_path(p, 12);
        assert!(s.starts_with('…'));
        assert_eq!(s.chars().count(), 12);
    }

    #[test]
    fn a_containment_group_still_counts_as_a_duplicate_set() {
        // The corpus is exactly this shape: source, reencode, crop and hflip are whole
        // copies, and clip30 is an excerpt of the same source. The clusterer stores a
        // single kind on the group and containment wins, so a group typed sub_clip must
        // still appear on the duplicate page when any pair inside it is a full copy.
        let files: Vec<FileRow> = ["source.mp4", "reencode.mp4", "clip30.mp4"]
            .iter()
            .enumerate()
            .map(|(i, name)| FileRow {
                id: FileId(i as u64 + 1),
                path: PathBuf::from(name),
                size: 1000,
                mtime_ns: 0,
                duration_ms: Some(if *name == "clip30.mp4" {
                    30_000
                } else {
                    240_000
                }),
                width: Some(1920),
                height: Some(1080),
                fps: None,
                codec: Some("h264".into()),
                bitrate: None,
                status: FileStatus::Ok,
                audio_state: Some("ok".into()),
                fingerprint_key: None,
                indexed_at: None,
            })
            .collect();
        let pair = |a: u64, b: u64, kind: RelationKind| PairMatch {
            a: FileId(a),
            b: FileId(b),
            kind,
            clip_is: Side::B,
            offset_ms: 0,
            segments: vec![TimeRange::new(0, 30_000)],
            clip_segments: Vec::new(),
            evidence: MatchEvidence::default(),
        };
        let lib = FullLibrary {
            library: cs_pipeline::Library {
                files,
                pairs: vec![
                    pair(1, 2, RelationKind::SameContent),
                    pair(1, 3, RelationKind::SubClip),
                ],
                groups: vec![Group {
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
                            role: MemberRole::Copy,
                            offset_ms: None,
                            shared: Vec::new(),
                        },
                        GroupMember {
                            file: FileId(3),
                            role: MemberRole::Clip,
                            offset_ms: Some(90_000),
                            shared: Vec::new(),
                        },
                    ],
                }],
            },
            stats: HashMap::new(),
        };
        let view = LibraryView::build(&lib);
        assert_eq!(view.count_for(Page::Duplicates), 1);
        assert_eq!(view.count_for(Page::Clips), 1);
        assert_eq!(
            view.groups_for(Page::Duplicates, &Filter::default(), SortKey::Duration)
                .len(),
            1
        );
    }

    #[test]
    fn clip_pairs_sort_by_shared_length_and_score() {
        let lib = FullLibrary {
            library: cs_pipeline::Library {
                files: vec![
                    FileRow {
                        id: FileId(1),
                        path: PathBuf::from("source.mp4"),
                        size: 9_000,
                        mtime_ns: 0,
                        duration_ms: Some(240_000),
                        width: None,
                        height: None,
                        fps: None,
                        codec: None,
                        bitrate: None,
                        status: FileStatus::Ok,
                        audio_state: None,
                        fingerprint_key: None,
                        indexed_at: None,
                    },
                    FileRow {
                        id: FileId(2),
                        path: PathBuf::from("clip30.mp4"),
                        size: 1_000,
                        mtime_ns: 0,
                        duration_ms: Some(30_000),
                        width: None,
                        height: None,
                        fps: None,
                        codec: None,
                        bitrate: None,
                        status: FileStatus::Ok,
                        audio_state: None,
                        fingerprint_key: None,
                        indexed_at: None,
                    },
                ],
                pairs: vec![
                    PairMatch {
                        a: FileId(1),
                        b: FileId(2),
                        kind: RelationKind::SubClip,
                        clip_is: Side::B,
                        offset_ms: 0,
                        segments: vec![TimeRange::new(0, 20_000)],
                        clip_segments: Vec::new(),
                        evidence: MatchEvidence {
                            visual_score: 0.0,
                            audio_score: Some(0.70),
                            ai_score: None,
                            algorithms: cs_core::AlgorithmFlags::AUDIO,
                        },
                    },
                    PairMatch {
                        a: FileId(1),
                        b: FileId(2),
                        kind: RelationKind::SubClip,
                        clip_is: Side::B,
                        offset_ms: 90_000,
                        segments: vec![TimeRange::new(0, 30_000)],
                        clip_segments: Vec::new(),
                        evidence: MatchEvidence {
                            visual_score: 0.0,
                            audio_score: Some(0.95),
                            ai_score: None,
                            algorithms: cs_core::AlgorithmFlags::AUDIO,
                        },
                    },
                ],
                groups: Vec::new(),
            },
            stats: HashMap::new(),
        };
        let view = LibraryView::build(&lib);
        let by_length = view.pairs_for(Page::Clips, &Filter::default(), SortKey::Duration);
        assert_eq!(by_length.len(), 2);
        assert_eq!(
            by_length[0].shared_ms(),
            30_000,
            "the longer shared interval comes first"
        );
        let by_score = view.pairs_for(Page::Clips, &Filter::default(), SortKey::Similarity);
        assert!((by_score[0].best_score() - 0.95).abs() < 1e-6);
    }

    #[test]
    fn only_nearly_complete_clips_count_as_fully_contained() {
        let mut p = pair(1, 2, RelationKind::SubClip);
        p.clip_ms = 30_000;
        p.offset_ms = 90_000;
        p.segments = vec![TimeRange::new(90_200, 120_000)];
        assert!(
            p.is_fully_contained(),
            "0.2 s edge loss is a boundary artifact"
        );
        assert_eq!(p.covered_ms(), 29_800);
        assert_eq!(p.uncovered_ms(), 200);

        // 5% of a short clip is noise: the relative floor has to hold as well.
        p.clip_ms = 4_000;
        p.offset_ms = 0;
        p.segments = vec![TimeRange::new(200, 4_000)];
        assert!(!p.is_fully_contained(), "200 ms of a 4 s clip is 5%");
        assert_eq!(p.covered_ms(), 3_800);

        // Five seconds is the absolute cap even on a long clip.
        p.clip_ms = 3_600_000;
        p.offset_ms = 0;
        p.segments = vec![TimeRange::new(5_001, 3_600_000)];
        assert!(!p.is_fully_contained());
        p.segments = vec![TimeRange::new(5_000, 3_600_000)];
        assert!(p.is_fully_contained());
    }

    #[test]
    fn clip_ranges_are_clamped_to_the_shorter_file() {
        // A source segment lying before the clip or past its end must not be drawn
        // on the clip's own track or counted as clip coverage.
        let mut p = pair(1, 2, RelationKind::SubClip);
        p.clip_ms = 30_000;
        p.offset_ms = 90_000;
        p.segments = vec![
            TimeRange::new(89_000, 100_000),
            TimeRange::new(110_000, 130_000),
            TimeRange::new(115_000, 119_000),
        ];
        let ranges = p.clip_segments();
        assert_eq!(
            ranges,
            vec![TimeRange::new(0, 10_000), TimeRange::new(20_000, 30_000)]
        );
        assert_eq!(p.covered_ms(), 20_000);
        assert!(!p.is_fully_contained());
    }

    #[test]
    fn stored_clip_ranges_handle_a_shifted_alignment() {
        // The source can contain a stretch of the clip at a different offset after
        // an insertion. Clip-side coverage must use the stored clip intervals, not
        // subtract one global offset from every source interval.
        let mut p = pair(1, 2, RelationKind::SubClip);
        p.clip_ms = 100_000;
        p.offset_ms = 5_000;
        p.segments = vec![TimeRange::new(0, 40_000), TimeRange::new(45_000, 100_000)];
        p.clip_ranges = vec![TimeRange::new(0, 50_000), TimeRange::new(50_000, 100_000)];
        assert_eq!(p.covered_ms(), 100_000);
        assert!(p.is_fully_contained());

        // Old rows have no clip ranges; the shifted projection remains the fallback.
        p.clip_ranges.clear();
        assert_eq!(p.covered_ms(), 90_000);
        assert!(
            !p.is_fully_contained(),
            "10 s of a 100 s clip is not fully contained"
        );
    }

    #[test]
    fn clip_counts_split_the_two_categories() {
        let lib = FullLibrary {
            library: cs_pipeline::Library {
                files: vec![
                    FileRow {
                        id: FileId(1),
                        path: PathBuf::from("source.mp4"),
                        size: 1,
                        mtime_ns: 0,
                        duration_ms: Some(240_000),
                        width: None,
                        height: None,
                        fps: None,
                        codec: None,
                        bitrate: None,
                        status: FileStatus::Ok,
                        audio_state: None,
                        fingerprint_key: None,
                        indexed_at: None,
                    },
                    FileRow {
                        id: FileId(2),
                        path: PathBuf::from("full.mp4"),
                        size: 1,
                        mtime_ns: 0,
                        duration_ms: Some(30_000),
                        width: None,
                        height: None,
                        fps: None,
                        codec: None,
                        bitrate: None,
                        status: FileStatus::Ok,
                        audio_state: None,
                        fingerprint_key: None,
                        indexed_at: None,
                    },
                    FileRow {
                        id: FileId(3),
                        path: PathBuf::from("half.mp4"),
                        size: 1,
                        mtime_ns: 0,
                        duration_ms: Some(30_000),
                        width: None,
                        height: None,
                        fps: None,
                        codec: None,
                        bitrate: None,
                        status: FileStatus::Ok,
                        audio_state: None,
                        fingerprint_key: None,
                        indexed_at: None,
                    },
                ],
                pairs: vec![
                    PairMatch {
                        a: FileId(1),
                        b: FileId(2),
                        kind: RelationKind::SubClip,
                        clip_is: Side::B,
                        offset_ms: 90_000,
                        segments: vec![TimeRange::new(90_200, 120_000)],
                        clip_segments: Vec::new(),
                        evidence: MatchEvidence::default(),
                    },
                    PairMatch {
                        a: FileId(1),
                        b: FileId(3),
                        kind: RelationKind::SubClip,
                        clip_is: Side::B,
                        offset_ms: 10_000,
                        segments: vec![TimeRange::new(10_000, 25_000)],
                        clip_segments: Vec::new(),
                        evidence: MatchEvidence::default(),
                    },
                ],
                groups: Vec::new(),
            },
            stats: HashMap::new(),
        };
        let view = LibraryView::build(&lib);
        assert_eq!(view.clip_counts(), (1, 1));
        assert_eq!(view.count_for(Page::Clips), 2);
        let contained = view.pairs_for(Page::Clips, &Filter::default(), SortKey::Duration);
        assert_eq!(contained.len(), 2, "pairs_for still lists both tables");
        let in_tab = |tab: ClipTab| {
            view.pairs_for(Page::Clips, &Filter::default(), SortKey::Duration)
                .into_iter()
                .filter(|p| match tab {
                    ClipTab::Contained => p.is_fully_contained(),
                    ClipTab::Partial => !p.is_fully_contained(),
                })
                .count()
        };
        assert_eq!(in_tab(ClipTab::Contained), 1);
        assert_eq!(in_tab(ClipTab::Partial), 1);
    }

    #[test]
    fn a_library_projection_pairs_members_with_their_scores() {
        let lib = FullLibrary {
            library: cs_pipeline::Library {
                files: Vec::new(),
                pairs: vec![PairMatch {
                    a: FileId(1),
                    b: FileId(2),
                    kind: RelationKind::SubClip,
                    clip_is: Side::B,
                    offset_ms: 1000,
                    segments: vec![TimeRange::new(1000, 2000)],
                    clip_segments: Vec::new(),
                    evidence: MatchEvidence {
                        visual_score: 0.0,
                        audio_score: Some(0.92),
                        ai_score: None,
                        algorithms: cs_core::AlgorithmFlags::AUDIO,
                    },
                }],
                groups: vec![Group {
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
                            offset_ms: Some(1000),
                            shared: vec![TimeRange::new(1000, 2000)],
                        },
                    ],
                }],
            },
            stats: HashMap::new(),
        };
        let view = LibraryView::build(&lib);
        // No file rows, so the group has no members and the pair is still listed.
        assert_eq!(view.total_pairs, 1);
        assert!(view.groups.contains_key(&1));
        assert_eq!(view.pairs[0].shared_ms(), 1000);
        assert!((view.pairs[0].best_score() - 0.92).abs() < 1e-6);
    }
    fn batch_mark_group() -> GroupView {
        let mk =
            |id: u64, role: MemberRole, duration_ms: u64, resolution: (u32, u32), size: u64| {
                let mut m = member(id, duration_ms / 1000, role);
                m.entry.duration_ms = duration_ms;
                m.entry.resolution = Some(resolution);
                m.entry.size = size;
                m
            };
        GroupView {
            id: 1,
            kind: RelationKind::SameContent,
            display_kind: RelationKind::SameContent,
            source: FileId(1),
            members: vec![
                mk(
                    1,
                    MemberRole::Source,
                    100_000,
                    (1920, 1080),
                    100 * 1024 * 1024,
                ),
                mk(2, MemberRole::Copy, 98_000, (1280, 720), 200 * 1024 * 1024),
                mk(3, MemberRole::Copy, 96_000, (3840, 2160), 150 * 1024 * 1024),
                mk(4, MemberRole::Clip, 30_000, (640, 360), 20 * 1024 * 1024),
            ],
            reclaimable_bytes: 0,
            expanded: true,
        }
    }

    #[test]
    fn batch_mark_plan_follows_quality_duration_resolution_and_size_priorities() {
        let group = batch_mark_group();
        let groups = [&group];
        let ids = |plan: &MarkPlan| plan.marks.clone();
        let balanced = plan_batch_marks(groups, KeepStrategy::Balanced, None, None);
        assert_eq!(ids(&balanced), vec![FileId(1), FileId(2)]);
        assert_eq!(balanced.release_bytes, 300 * 1024 * 1024);
        assert_eq!(balanced.groups_touched, 1);
        let longest = plan_batch_marks(groups, KeepStrategy::Longest, None, None);
        assert_eq!(ids(&longest), vec![FileId(2), FileId(3)]);
        let resolution = plan_batch_marks(groups, KeepStrategy::HighestResolution, None, None);
        assert_eq!(ids(&resolution), vec![FileId(1), FileId(2)]);
        let largest = plan_batch_marks(groups, KeepStrategy::LargestSize, None, None);
        assert_eq!(ids(&largest), vec![FileId(1), FileId(3)]);
        for plan in [balanced, longest, resolution, largest] {
            assert!(
                !plan.marks.contains(&FileId(4)),
                "clip members are never auto-marked"
            );
        }
    }

    #[test]
    fn batch_mark_limits_leave_large_or_long_candidates_unmarked() {
        let group = batch_mark_group();
        let groups = [&group];
        let size_limited = plan_batch_marks(
            groups,
            KeepStrategy::Balanced,
            None,
            Some(150 * 1024 * 1024),
        );
        assert_eq!(size_limited.marks, vec![FileId(1)]);
        assert_eq!(size_limited.release_bytes, 100 * 1024 * 1024);
        assert_eq!(size_limited.skipped_by_limit, 1);
        let duration_limited = plan_batch_marks(groups, KeepStrategy::Balanced, Some(97_000), None);
        assert!(duration_limited.marks.is_empty());
        assert_eq!(duration_limited.skipped_by_limit, 2);
        assert_eq!(duration_limited.groups_touched, 0);
    }
}
