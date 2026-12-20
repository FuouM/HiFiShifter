//! Source-domain identity and user edit overlay of param blocks, plus the derived view types.
//!
//! `projection` consumes only the source-domain types; `compose` produces `ParamBlockView`;
//! `editing` only rewrites `ParamBlockEditSet`. No absolute project frame may appear in
//! `UserParamBlock`; absolute frames are derived results in `ParamBlockView` only.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

fn is_false(value: &bool) -> bool {
    !*value
}

/// Stable identity of a Take occurrence in the project.
///
/// `clip_id` is the project-stable Clip identity (not a host runtime namespace); `take_id` is
/// the content identity. Both are required: one Take can appear in several Clips, and one Clip
/// can switch Takes.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TakeKey {
    pub clip_id: String,
    pub take_id: String,
}

/// A source-domain interval belonging to one loop cycle of a Take.
///
/// `source_start_sec` / `source_end_sec` are source-media seconds, never project seconds.
/// `cycle = 0` is the only cycle of a non-Loop Clip; a Loop Clip has one value per cycle.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TakeSpan {
    pub clip_id: String,
    pub take_id: String,
    pub cycle: u32,
    pub source_start_sec: f64,
    pub source_end_sec: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub syllable_id: Option<String>,
    pub label: BlockLabel,
}

impl TakeSpan {
    pub fn key(&self) -> TakeKey {
        TakeKey {
            clip_id: self.clip_id.clone(),
            take_id: self.take_id.clone(),
        }
    }

    pub fn width_sec(&self) -> f64 {
        (self.source_end_sec - self.source_start_sec).max(0.0)
    }

    pub fn overlaps(&self, other: &TakeSpan) -> bool {
        self.source_start_sec < other.source_end_sec - 1e-12
            && other.source_start_sec < self.source_end_sec - 1e-12
    }
}

/// Semantic label of a block; UI and debugging only, no effect on compose priority.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BlockLabel {
    Syllable,
    Phoneme,
    MidiNote,
    GameBaseline,
    Manual,
}

/// Free block with no Take origin; only for blocks drawn in empty space.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RootSpan {
    pub start_sec: f64,
    pub end_sec: f64,
}

impl RootSpan {
    pub fn width_sec(&self) -> f64 {
        (self.end_sec - self.start_sec).max(0.0)
    }
}

/// Geometry of a user block: Take source-domain members, or a free block in empty space.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum BlockGeometry {
    Take {
        members: Vec<TakeSpan>,
    },
    Root {
        span: RootSpan,
    },
    /// First-class group container: `children` is the only geometric truth; the group keeps no
    /// merged members or snapshot.
    Group {
        children: Vec<UserParamBlock>,
    },
}

/// Ownership override of a user block over base blocks.
///
/// - `full = true`: when these spans hit a whole base block, hide the entire base block; any
///   part cut off by a shortened visible geometry stays empty;
/// - `full = false`: cover only the projected intervals of these spans (base block fragments).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BaseCover {
    pub spans: Vec<TakeSpan>,
    pub full: bool,
}

/// Declarative user block.
///
/// The user only declares which source intervals belong to one block. Display intervals,
/// member projection and transition widths are all derived by `compose`; no absolute frames
/// are stored here.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", from = "UserParamBlockWire")]
pub struct UserParamBlock {
    /// Stable user block id; never changes after creation.
    pub id: String,
    pub geometry: BlockGeometry,
    /// Deletion tombstone: suppresses base only, produces no display block.
    #[serde(default, skip_serializing_if = "is_false")]
    pub deleted: bool,
    /// Manually drawn block; drives UI menus and value semantics.
    #[serde(default, skip_serializing_if = "is_false")]
    pub manual: bool,
    /// Logical center of a manual/Pitch block; usually None for other params.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<f64>,
    /// Smoothing width between this block's right edge and the next block, source seconds.
    /// Meaningful for Take blocks only; Root blocks interpret it as project seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transition_out_sec: Option<f64>,
    /// Deterministic sort key when several blocks are created in one revision.
    #[serde(default)]
    pub created_seq: u64,
    /// Records which base block segment this block replaces; None for plain manual blocks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_cover: Option<BaseCover>,
}

impl UserParamBlock {
    pub fn members(&self) -> &[TakeSpan] {
        match &self.geometry {
            BlockGeometry::Take { members } => members,
            BlockGeometry::Root { .. } | BlockGeometry::Group { .. } => &[],
        }
    }

    pub fn is_take(&self) -> bool {
        matches!(self.geometry, BlockGeometry::Take { .. })
    }

    pub fn children(&self) -> Option<&[UserParamBlock]> {
        match &self.geometry {
            BlockGeometry::Group { children } => Some(children),
            _ => None,
        }
    }

    pub fn is_group(&self) -> bool {
        matches!(self.geometry, BlockGeometry::Group { .. })
    }

    /// Flatten a group. Nesting is forbidden at creation; recursion only guards old data.
    pub fn flatten_children(&self) -> Vec<&UserParamBlock> {
        let mut out = Vec::new();
        fn visit<'a>(block: &'a UserParamBlock, out: &mut Vec<&'a UserParamBlock>) {
            match &block.geometry {
                BlockGeometry::Group { children } => {
                    for child in children {
                        visit(child, out);
                    }
                }
                _ => out.push(block),
            }
        }
        if let BlockGeometry::Group { children } = &self.geometry {
            for child in children {
                visit(child, &mut out);
            }
        }
        out
    }

    /// Collect all leaf members of a group recursively.
    pub fn leaf_members(&self) -> Vec<TakeSpan> {
        self.flatten_children()
            .into_iter()
            .flat_map(|child| child.members().iter().cloned())
            .collect()
    }

    /// The common value, only when every child has the same value.
    pub fn group_common_value(&self) -> Option<f64> {
        let children = self.flatten_children();
        let first = children.first()?.value?;
        children
            .iter()
            .all(|child| child.value == Some(first))
            .then_some(first)
    }
}

/// One-time load normalization from wire v1 to v2.
///
/// v1 groups were a dual "merged geometry + groupedFrom snapshot" form; v2 only knows
/// `BlockGeometry::Group { children }`. The old snapshot is converted and its fields dropped,
/// so no second geometric truth exists at runtime.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UserParamBlockWire {
    id: String,
    geometry: BlockGeometryWire,
    #[serde(default)]
    deleted: bool,
    #[serde(default)]
    manual: bool,
    #[serde(default)]
    value: Option<f64>,
    #[serde(default)]
    transition_out_sec: Option<f64>,
    #[serde(default)]
    created_seq: u64,
    #[serde(default)]
    base_cover: Option<BaseCover>,
    #[serde(default)]
    grouped_from: Option<Vec<UserParamBlockWire>>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum BlockGeometryWire {
    Take { members: Vec<TakeSpan> },
    Root { span: RootSpan },
    Group { children: Vec<UserParamBlockWire> },
}

impl From<BlockGeometryWire> for BlockGeometry {
    fn from(value: BlockGeometryWire) -> Self {
        match value {
            BlockGeometryWire::Take { members } => Self::Take { members },
            BlockGeometryWire::Root { span } => Self::Root { span },
            BlockGeometryWire::Group { children } => Self::Group {
                children: children.into_iter().map(UserParamBlock::from).collect(),
            },
        }
    }
}

impl From<UserParamBlockWire> for UserParamBlock {
    fn from(value: UserParamBlockWire) -> Self {
        let geometry = match value.grouped_from {
            Some(children) if children.len() >= 2 => BlockGeometry::Group {
                children: children.into_iter().map(UserParamBlock::from).collect(),
            },
            _ => value.geometry.into(),
        };
        Self {
            id: value.id,
            geometry,
            deleted: value.deleted,
            manual: value.manual,
            value: value.value,
            transition_out_sec: value.transition_out_sec,
            created_seq: value.created_seq,
            base_cover: value.base_cover,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ParamBlockEditSetWire {
    #[serde(default)]
    schema_version: u32,
    #[serde(default)]
    revision: u64,
    #[serde(default)]
    blocks: Vec<UserParamBlockWire>,
}

impl From<ParamBlockEditSetWire> for ParamBlockEditSet {
    fn from(value: ParamBlockEditSetWire) -> Self {
        // v1 and missing versions are normalized on load; runtime only sees 2.
        let _ = value.schema_version;
        Self {
            schema_version: 2,
            revision: value.revision,
            blocks: value.blocks.into_iter().map(UserParamBlock::from).collect(),
        }
    }
}

/// User edit overlay of one root parameter line.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    rename_all = "camelCase",
    deny_unknown_fields,
    from = "ParamBlockEditSetWire"
)]
pub struct ParamBlockEditSet {
    pub schema_version: u32,
    pub revision: u64,
    #[serde(default)]
    pub blocks: Vec<UserParamBlock>,
}

impl Default for ParamBlockEditSet {
    fn default() -> Self {
        Self {
            schema_version: 2,
            revision: 0,
            blocks: Vec::new(),
        }
    }
}

impl ParamBlockEditSet {
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    pub fn validate(&self) -> Result<(), String> {
        super::validate::validate_edit_set(self)
    }

    pub fn next_seq(&self) -> u64 {
        self.blocks
            .iter()
            .map(|block| block.created_seq)
            .max()
            .unwrap_or(0)
            .saturating_add(1)
    }

    /// Replace all user blocks; the revision only increases.
    pub fn replace(
        &self,
        expected_revision: u64,
        blocks: Vec<UserParamBlock>,
    ) -> Result<Self, String> {
        if self.revision != expected_revision {
            return Err("Conflict: parameter block edits changed".into());
        }
        let mut next = self.clone();
        next.blocks = blocks;
        next.blocks
            .sort_by(|a, b| a.created_seq.cmp(&b.created_seq).then(a.id.cmp(&b.id)));
        next.revision = self.revision.saturating_add(1);
        next.validate()?;
        Ok(next)
    }

    /// Restore from a history snapshot; the host reassigns a larger revision.
    pub fn restore_snapshot(snapshot: &ParamBlockEditSet, current_revision: u64) -> Self {
        let mut restored = snapshot.clone();
        restored.revision = current_revision.saturating_add(1);
        restored
    }

    /// Remove members pointing at Takes that no longer exist; returns the number of pruned
    /// blocks. Orphans are kept by default; call this only when the caller explicitly asks
    /// to delete invalid blocks.
    ///
    /// Groups prune their children recursively; an empty group is deleted and a group left
    /// with one child degrades to a plain block.
    pub fn prune_missing_takes(&mut self, allowed: &BTreeSet<TakeKey>) -> usize {
        fn prune_block(
            block: &UserParamBlock,
            allowed: &BTreeSet<TakeKey>,
        ) -> Option<UserParamBlock> {
            let mut next = block.clone();
            match &next.geometry {
                BlockGeometry::Group { children } => {
                    let kept: Vec<UserParamBlock> = children
                        .iter()
                        .filter_map(|child| prune_block(child, allowed))
                        .collect();
                    if kept.is_empty() {
                        return None;
                    }
                    if kept.len() == 1 {
                        return kept.into_iter().next();
                    }
                    next.geometry = BlockGeometry::Group { children: kept };
                    Some(next)
                }
                BlockGeometry::Take { members } => {
                    let kept: Vec<TakeSpan> = members
                        .iter()
                        .filter(|member| allowed.contains(&member.key()))
                        .cloned()
                        .collect();
                    if kept.is_empty() {
                        return None;
                    }
                    next.geometry = BlockGeometry::Take { members: kept };
                    Some(next)
                }
                BlockGeometry::Root { .. } => Some(next),
            }
        }

        let before = self.blocks.len();
        self.blocks = self
            .blocks
            .iter()
            .filter_map(|block| prune_block(block, allowed))
            .collect();
        before.saturating_sub(self.blocks.len())
    }
}

/// Derived view. Never authoritative; the App must clear it before saving.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParamBlockView {
    pub schema_version: u32,
    pub root_track_id: String,
    pub edit_revision: u64,
    pub layout_key: String,
    pub frame_period_ms: f64,
    pub blocks: Vec<ProjectedParamBlock>,
    #[serde(default)]
    pub orphan_count: usize,
    #[serde(default)]
    pub analysis_pending: bool,
}

impl ParamBlockView {
    pub fn empty(root: &str, frame_period_ms: f64) -> Self {
        Self {
            schema_version: 1,
            root_track_id: root.to_owned(),
            edit_revision: 0,
            layout_key: String::new(),
            frame_period_ms,
            blocks: Vec::new(),
            orphan_count: 0,
            analysis_pending: false,
        }
    }
}

/// A projected visible block.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectedParamBlock {
    pub id: String,
    /// Id of the owning user block. Base blocks have none; every fragment of a multi-run user
    /// block points at its parent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_block_id: Option<String>,
    pub start_frame: u32,
    pub end_frame_exclusive: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transition_frames: Option<u32>,
    pub kind: ProjectedBlockKind,
    pub members: Vec<ProjectedMember>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<f64>,
    /// Read-only source note for single-member blocks; never persisted in edits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_note: Option<f32>,
    /// `clipId|takeId|cycle` identity for cross-source adjacency checks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_key: Option<String>,
    /// Stable full-source note-event identity; view-only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_event_id: Option<String>,
    /// Visible interval starts/ends inside its source span.
    #[serde(default, skip_serializing_if = "is_false")]
    pub cut_start: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub cut_end: bool,
    /// Ownership override of a base block candidate; None for user blocks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_cover: Option<BaseCover>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectedMember {
    pub clip_id: String,
    pub take_id: String,
    pub cycle: u32,
    pub source_start_sec: f64,
    pub source_end_sec: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub syllable_id: Option<String>,
    /// Semantic label of the member; preserved on edit write-back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<BlockLabel>,
    pub start_frame: u32,
    pub end_frame_exclusive: u32,
    /// Source seconds at the start / end of this visible frame interval (directional:
    /// start > end when reversed).
    pub frame_source_start_sec: f64,
    pub frame_source_end_sec: f64,
    /// Source range covered by the visible interval (source order; for BaseCover / fragment
    /// materialization).
    pub visible_source_start_sec: f64,
    pub visible_source_end_sec: f64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub cut_start: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub cut_end: bool,
}

/// Edit-capability tag of a view block.
///
/// `Grouped` means only a reversible group; the member count of a run does not matter.
/// See `ProjectedBlockKind` in the design notes page.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ProjectedBlockKind {
    Base,
    User,
    Grouped,
    Manual,
}

/// GAME initial segmentation baseline: a source-domain snapshot, replaced only by an explicit
/// user refresh.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameBlockBaseline {
    pub revision: u64,
    pub algorithm: String,
    pub algorithm_version: u32,
    pub source_spans_sec: Vec<crate::pitch_analysis::SyllableSpan>,
    /// Union of the source windows already represented by `source_spans_sec`.
    pub analyzed_window_sec: [f64; 2],
}

impl GameBlockBaseline {
    /// A reanalysis of a wider window extends the frozen baseline instead of
    /// discarding spans that are still valid; an algorithm change replaces it.
    pub fn merge_window(
        &mut self,
        algorithm: &str,
        algorithm_version: u32,
        window: [f64; 2],
        spans: &[crate::pitch_analysis::SyllableSpan],
    ) {
        if self.algorithm != algorithm
            || self.algorithm_version != algorithm_version
            || self.source_spans_sec.is_empty()
        {
            self.algorithm = algorithm.to_owned();
            self.algorithm_version = algorithm_version;
            self.source_spans_sec = spans.to_vec();
            self.analyzed_window_sec = window;
            return;
        }
        let prior = self.analyzed_window_sec;
        if window[0] >= prior[0] - 1e-6 && window[1] <= prior[1] + 1e-6 {
            return;
        }
        for span in spans {
            let event_id = span.event_id.clone().unwrap_or_else(|| {
                crate::pitch_analysis::source_event_id(span.start_sec, span.end_sec)
            });
            let duplicate = self.source_spans_sec.iter().any(|existing| {
                existing.event_id.as_deref() == Some(event_id.as_str())
                    || ((existing.start_sec - span.start_sec).abs() <= 1e-9
                        && (existing.end_sec - span.end_sec).abs() <= 1e-9)
            });
            if !duplicate {
                let mut owned = span.clone();
                owned.event_id = Some(event_id);
                self.source_spans_sec.push(owned);
            }
        }
        self.source_spans_sec = crate::pitch_analysis::normalize_source_spans(std::mem::take(
            &mut self.source_spans_sec,
        ));
        self.analyzed_window_sec = [prior[0].min(window[0]), prior[1].max(window[1])];
    }
}

/// Update the optional frozen baseline for one completed GAME analysis.
/// Kept in the kernel so App and plugin share the same window-merge policy.
pub fn merge_game_baseline(
    baseline: &mut Option<GameBlockBaseline>,
    algorithm: &str,
    algorithm_version: u32,
    window: [f64; 2],
    spans: &[crate::pitch_analysis::SyllableSpan],
) {
    let entry = baseline.get_or_insert_with(|| GameBlockBaseline {
        revision: 1,
        algorithm: algorithm.to_owned(),
        algorithm_version,
        source_spans_sec: Vec::new(),
        analyzed_window_sec: window,
    });
    entry.merge_window(algorithm, algorithm_version, window, spans);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_edit_set_always_serializes_blocks_array() {
        let value = serde_json::to_value(ParamBlockEditSet::default()).unwrap();
        assert_eq!(value["blocks"], serde_json::json!([]));
    }
}
