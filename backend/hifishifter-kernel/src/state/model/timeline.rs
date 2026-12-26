//! `TimelineState` / `ProjectState` definitions, defaults and track helpers.
//!
//! Design notes: docs/backend/hifishifter-kernel/state/model.md

use super::*;
use crate::models::TimelineTrack;
use crate::project::CustomScale;
use crate::time_stretch::UserStretchAlgorithm;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineState {
    pub tracks: Vec<Track>,
    pub clips: Vec<Clip>,
    #[serde(default)]
    pub selected_track_id: Option<String>,
    #[serde(default)]
    pub selected_clip_id: Option<String>,
    pub bpm: f64,
    /// Seconds before the first complete bar (pickup / lead-in offset). 0 = none.
    #[serde(default)]
    pub bar_offset_sec: f64,
    /// Beats in the pickup before the first complete bar. 0 = none.
    #[serde(default)]
    pub pickup_beats: f64,
    #[serde(default)]
    pub playhead_sec: f64,
    pub project_sec: f64,

    #[serde(
        default,
        skip_serializing_if = "btree_map_string_track_params_is_empty"
    )]
    pub params_by_root_track: BTreeMap<String, TrackParamsState>,

    #[serde(
        default = "default_project_scale_notes",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub project_scale_notes: Vec<u8>,

    /// Tempo map (`None` = none; use the global BPM / time signature / scale). Points ascend by
    /// position_sec and the first point must sit at 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tempo_map: Option<Vec<TempoPointData>>,

    #[serde(default = "default_next_track_order")]
    pub next_track_order: i32,

    #[serde(default, skip_serializing_if = "hash_set_string_is_empty")]
    pub disabled_group_ids: HashSet<String>,
}

#[derive(Debug, Clone)]
pub struct ProjectState {
    pub name: String,
    pub path: Option<String>,
    pub dirty: bool,
    pub recent: Vec<String>,
    pub notes_markdown: String,
    /// Notebook attachment registry (image / clipboard payloads). Bytes are embedded in the
    /// project file as base64; see the module comment of `crate::notebook_assets`.
    pub notebook_assets: crate::notebook_assets::NotebookAssetMap,
    /// Undo section gate for notebook edits: once set, the next notebook write starts a new
    /// step instead of merging into the frontier one (triggered by `seal_project_notes_history`).
    pub notes_history_sealed: bool,
    pub base_scale: String,
    pub use_custom_scale: bool,
    pub custom_scale: Option<CustomScale>,
    pub beats_per_bar: u32,
    /// Project baseline time-signature denominator (1/2/4/8/16/32).
    pub time_signature_denominator: u32,
    pub grid_size: String,
    pub stretch_algorithm_override: Option<UserStretchAlgorithm>,
    pub hifigan_mel_stretch_override: Option<bool>,
    /// Whether saving writes the UNDO history data (project-level setting). New projects take
    /// the global default (`UiSettings::save_undo_history_by_default`), afterwards the project
    /// file persists it; opening always tries to read UNDO data regardless of this switch.
    pub save_undo_history: bool,
    pub allow_close: bool,
}

impl Default for ProjectState {
    fn default() -> Self {
        Self {
            name: "Untitled".to_string(),
            path: None,
            dirty: false,
            recent: Vec::new(),
            notes_markdown: String::new(),
            notebook_assets: crate::notebook_assets::NotebookAssetMap::new(),
            notes_history_sealed: false,
            base_scale: "C".to_string(),
            use_custom_scale: false,
            custom_scale: None,
            beats_per_bar: 4,
            time_signature_denominator: 4,
            grid_size: "1/4".to_string(),
            stretch_algorithm_override: None,
            hifigan_mel_stretch_override: None,
            save_undo_history: false,
            allow_close: false,
        }
    }
}

impl Default for TimelineState {
    fn default() -> Self {
        let track_id = "track_main".to_string();
        Self {
            tracks: vec![Track {
                id: track_id.clone(),
                name: "Main".to_string(),
                parent_id: None,
                order: 0,
                muted: false,
                solo: false,
                volume: 1.0,

                compose_enabled: false,
                pitch_analysis_algo: PitchAnalysisAlgo::default(),
                color: track_palette_color(0),
            }],
            clips: vec![],
            selected_track_id: Some(track_id),
            selected_clip_id: None,
            bpm: 120.0,
            bar_offset_sec: 0.0,
            pickup_beats: 0.0,
            playhead_sec: 0.0,
            project_sec: 32.0, // 64 beats @ 120 BPM = 32 sec

            params_by_root_track: BTreeMap::new(),
            project_scale_notes: default_project_scale_notes(),
            tempo_map: None,
            next_track_order: 1,
            disabled_group_ids: HashSet::new(),
        }
    }
}

pub fn new_id(prefix: &str) -> String {
    format!("{}_{}", prefix, Uuid::new_v4().simple())
}

pub(in crate::state) fn build_track_payload(tracks: &[Track]) -> Vec<TimelineTrack> {
    // Group by parent and keep stable ordering by `order`.
    let mut by_parent: HashMap<Option<String>, Vec<Track>> = HashMap::new();
    for t in tracks.iter().cloned() {
        by_parent.entry(t.parent_id.clone()).or_default().push(t);
    }
    for v in by_parent.values_mut() {
        v.sort_by_key(|t| t.order);
    }

    // Roots in order.
    let roots = by_parent.get(&None).cloned().unwrap_or_else(Vec::new);

    let mut out: Vec<TimelineTrack> = Vec::with_capacity(tracks.len());

    fn dfs(
        t: &Track,
        depth: u32,
        by_parent: &HashMap<Option<String>, Vec<Track>>,
        out: &mut Vec<TimelineTrack>,
    ) {
        let children = by_parent
            .get(&Some(t.id.clone()))
            .cloned()
            .unwrap_or_else(Vec::new);
        let child_ids = children.iter().map(|c| c.id.clone()).collect::<Vec<_>>();

        out.push(TimelineTrack {
            id: t.id.clone(),
            name: t.name.clone(),
            parent_id: t.parent_id.clone(),
            depth: Some(depth),
            child_track_ids: Some(child_ids),
            muted: t.muted,
            solo: t.solo,
            volume: t.volume,
            compose_enabled: t.compose_enabled,
            pitch_analysis_algo: t.pitch_analysis_algo.id().to_string(),
            color: t.color.clone(),
        });

        for c in children {
            dfs(&c, depth + 1, by_parent, out);
        }
    }

    for r in roots {
        dfs(&r, 0, &by_parent, &mut out);
    }

    // Any orphans (missing parent) appended.
    if out.len() != tracks.len() {
        let mut seen: BTreeMap<String, bool> = BTreeMap::new();
        for t in &out {
            seen.insert(t.id.clone(), true);
        }
        for t in tracks {
            if !seen.contains_key(&t.id) {
                out.push(TimelineTrack {
                    id: t.id.clone(),
                    name: t.name.clone(),
                    parent_id: t.parent_id.clone(),
                    depth: Some(0),
                    child_track_ids: Some(vec![]),
                    muted: t.muted,
                    solo: t.solo,
                    volume: t.volume,
                    compose_enabled: t.compose_enabled,
                    pitch_analysis_algo: t.pitch_analysis_algo.id().to_string(),
                    color: t.color.clone(),
                });
            }
        }
    }

    out
}

/// **Pure** close-gaps computation needing only each clip's `(id, start, length)`. It is
/// shared by the actor (holding the timeline) and the host UI thread (which may read only a
/// **lock-free** clip index and must never take the actor's timeline lock), so the two paths
/// cannot diverge. Semantics are identical to [`TimelineState::close_track_gaps_moves`].
pub fn close_track_gaps_moves_from(
    clips: &[(String, f64, f64)],
    from_sec: f64,
) -> Vec<MoveClipPayload> {
    let from_ok = from_sec.is_finite();
    // Stable sort by start ascending; equal starts keep their order.
    let mut ordered = clips.to_vec();
    ordered.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    let mut moves: Vec<MoveClipPayload> = Vec::new();
    // cursor: max end of placed content (incl. unaffected parts), the alignment target of the
    // next gapped clip; initial 0 = project start.
    let mut cursor = 0.0f64;
    // Previous clip's original end (to judge the original gap) and its shift (overlapping
    // followers inherit the same shift).
    let mut prev_end = f64::NEG_INFINITY;
    let mut prev_delta = 0.0f64;
    for (id, start_sec, length_sec) in ordered {
        let end = start_sec + length_sec;
        if !from_ok || start_sec <= from_sec {
            // Clip before (or containing) the click position: stays, only advances the cursor.
            cursor = cursor.max(end);
            prev_end = end;
            prev_delta = 0.0;
            continue;
        }
        let orig_gap = start_sec - prev_end;
        let delta = if !prev_end.is_finite() || orig_gap > 1e-9 {
            cursor - start_sec
        } else {
            prev_delta
        };
        if delta.abs() > 1e-9 {
            let target = (start_sec + delta).max(0.0);
            moves.push(MoveClipPayload {
                clip_id: id,
                start_sec: target,
                track_id: None,
                ..Default::default()
            });
            prev_delta = target - start_sec;
        } else {
            prev_delta = 0.0;
        }
        cursor = cursor.max(start_sec + delta + length_sec);
        prev_end = end;
    }
    moves
}
