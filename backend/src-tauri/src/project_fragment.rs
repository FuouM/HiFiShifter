//! Project-fragment serialization and merge helpers.
//!
//! A `ProjectFragment` is a self-contained piece of a HiFiShifter project:
//! tracks, clips, root-track parameter curves and (for clip selections) the
//! automation slices that belong to each copied clip.  The same type is used
//! for native cross-process timeline copy/paste, whole-track copy/paste, and
//! merging another project into the current one.

use crate::state::{
    new_id, Clip, LinkedParamCurvesPayload, SynthPipelineKind, TimelineState, Track,
};
use hifishifter_kernel::error_code::ErrorCode;

/// Shifts the bulk parameters (global curves carried by a Tracks/Project fragment) with the
/// paste anchor: merge shifts clips by `time_offset_sec`, so curves must shift too, or pasted
/// clips lose / misplace their parameter lines. Missing head is filled with parameter defaults;
/// a negative shift trims the out-of-range head.
fn shift_track_params_for_merge(
    params: &crate::state::TrackParamsState,
    delta_frames: isize,
    kind: SynthPipelineKind,
) -> crate::state::TrackParamsState {
    fn shift_curve(curve: &[f32], delta: isize, default: f32) -> Vec<f32> {
        if delta == 0 {
            return curve.to_vec();
        }
        if delta > 0 {
            let mut out = vec![default; delta as usize];
            out.extend_from_slice(curve);
            out
        } else {
            let n = (-delta) as usize;
            if n >= curve.len() {
                Vec::new()
            } else {
                curve[n..].to_vec()
            }
        }
    }

    let mut out = params.clone();
    // Merge records only reference Clip/Take identity; they do not shift with parameter frames.
    out.param_block_edits = Default::default();
    out.param_block_view = None;
    out.pitch_orig = shift_curve(&params.pitch_orig, delta_frames, 0.0);
    out.pitch_edit = shift_curve(&params.pitch_edit, delta_frames, 0.0);
    out.tension_edit = shift_curve(&params.tension_edit, delta_frames, 0.0);
    out.pending_pitch_offset = params
        .pending_pitch_offset
        .as_ref()
        .map(|pending| shift_curve(pending, delta_frames, 0.0));
    out.extra_curves = params
        .extra_curves
        .iter()
        .map(|(key, curve)| {
            let default_value =
                hifishifter_kernel::renderer::common_params::automation_curve_pad_value(kind, key);
            (key.clone(), shift_curve(curve, delta_frames, default_value))
        })
        .collect();
    out
}
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectFragmentKind {
    Clips,
    Tracks,
    Project,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectFragment {
    pub version: u32,
    pub kind: ProjectFragmentKind,
    pub source_project_name: String,
    pub timeline: TimelineState,
    /// Per-source-clip automation slices for clip selections.  For whole-track
    /// and whole-project fragments the complete `timeline.params_by_root_track`
    /// is used instead.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub linked_params_by_clip: BTreeMap<String, LinkedParamCurvesPayload>,
}

impl ProjectFragment {
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        rmp_serde::to_vec_named(self).map_err(|e| format!("clipboard_serialize_failed: {}", e))
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        let fragment: Self =
            rmp_serde::from_slice(bytes).map_err(|e| format!("clipboard_parse_failed: {}", e))?;
        if !matches!(fragment.version, 1 | 2) {
            return Err(format!(
                "clipboard_parse_failed: unsupported version {}",
                fragment.version
            ));
        }
        Ok(fragment)
    }
}

fn clip_end_sec(clip: &Clip) -> f64 {
    (clip.start_sec + clip.length_sec).max(0.0)
}

fn max_clip_end_sec(timeline: &TimelineState) -> f64 {
    timeline
        .clips
        .iter()
        .map(clip_end_sec)
        .fold(0.0_f64, f64::max)
}

fn minimal_timeline_shell(source: &TimelineState) -> TimelineState {
    let mut timeline = TimelineState::default();
    timeline.bpm = source.bpm;
    timeline.playhead_sec = source.playhead_sec;
    timeline.project_sec = source.project_sec;
    timeline.project_scale_notes = source.project_scale_notes.clone();
    timeline.selected_track_id = None;
    timeline.selected_clip_id = None;
    timeline.next_track_order = 1;
    timeline
}

fn expand_track_ids_with_ancestors(
    timeline: &TimelineState,
    track_ids: &[String],
) -> BTreeSet<String> {
    let mut selected: BTreeSet<String> = BTreeSet::new();
    for track_id in track_ids {
        let mut cursor = Some(track_id.clone());
        while let Some(id) = cursor {
            if !selected.insert(id.clone()) {
                break;
            }
            cursor = timeline
                .tracks
                .iter()
                .find(|track| track.id == id)
                .and_then(|track| track.parent_id.clone());
        }
    }
    selected
}

fn expand_track_ids_with_ancestors_and_descendants(
    timeline: &TimelineState,
    track_ids: &[String],
) -> BTreeSet<String> {
    let mut selected = expand_track_ids_with_ancestors(timeline, track_ids);

    let mut queue: Vec<String> = track_ids.to_vec();
    while let Some(id) = queue.pop() {
        for child in timeline
            .tracks
            .iter()
            .filter(|track| track.parent_id.as_deref() == Some(id.as_str()))
            .map(|track| track.id.clone())
        {
            if selected.insert(child.clone()) {
                queue.push(child);
            }
        }
    }

    selected
}

fn ordered_selected_tracks(timeline: &TimelineState, selected: &BTreeSet<String>) -> Vec<Track> {
    // The source timeline's Vec order == display order (normalize_track_vec invariant): filtering
    // keeps relative order; re-sorting by `order` would interleave tracks of different levels
    // (child and root tracks have independent sibling order spaces).
    timeline
        .tracks
        .iter()
        .filter(|track| selected.contains(&track.id))
        .cloned()
        .collect()
}

fn selected_clips(timeline: &TimelineState, clip_ids: &[String]) -> Vec<Clip> {
    let unique: Vec<String> = {
        let mut seen = BTreeSet::new();
        clip_ids
            .iter()
            .filter(|id| seen.insert((*id).clone()))
            .cloned()
            .collect()
    };
    timeline
        .clips
        .iter()
        .filter(|clip| unique.contains(&clip.id))
        .cloned()
        .collect()
}

pub fn build_clip_fragment(
    timeline: &TimelineState,
    clip_ids: &[String],
    source_project_name: String,
) -> Result<ProjectFragment, String> {
    let clips = selected_clips(timeline, clip_ids);
    if clips.is_empty() {
        return Err(ErrorCode::NoClipsSelected.code().to_string());
    }

    // Smart hierarchy preservation: when the selection covers every clip in
    // each affected root track, the user is transferring whole track groups
    // (e.g. Ctrl+A followed by Ctrl+C). In that case produce a full Tracks
    // fragment so the root track, child tracks, full parameter curves and
    // pitch_orig are all pasted together.
    let selected_ids: BTreeSet<String> = clips.iter().map(|clip| clip.id.clone()).collect();
    let mut affected_roots: BTreeSet<String> = BTreeSet::new();
    for clip in &clips {
        if let Some(root) = timeline.resolve_root_track_id(&clip.track_id) {
            affected_roots.insert(root);
        }
    }
    let full_subtree_selection = !affected_roots.is_empty()
        && affected_roots.iter().all(|root| {
            timeline
                .clips
                .iter()
                .filter(|clip| {
                    timeline.resolve_root_track_id(&clip.track_id).as_deref() == Some(root.as_str())
                })
                .all(|clip| selected_ids.contains(&clip.id))
        });
    if full_subtree_selection {
        let root_ids: Vec<String> = affected_roots.into_iter().collect();
        return build_track_fragment(timeline, &root_ids, source_project_name);
    }

    let owning_track_ids: BTreeSet<String> =
        clips.iter().map(|clip| clip.track_id.clone()).collect();
    let owning_track_ids_vec: Vec<String> = owning_track_ids.iter().cloned().collect();
    let selected_track_ids = expand_track_ids_with_ancestors(timeline, &owning_track_ids_vec);

    let mut fragment_timeline = minimal_timeline_shell(timeline);
    fragment_timeline.tracks = ordered_selected_tracks(timeline, &selected_track_ids);
    fragment_timeline.clips = clips
        .into_iter()
        .map(|mut clip| {
            clip.clear_waveform_preview_caches();
            clip
        })
        .collect();
    fragment_timeline.project_sec = max_clip_end_sec(&fragment_timeline).max(4.0).ceil();
    fragment_timeline.next_track_order = fragment_timeline.tracks.len() as i32 + 1;

    let mut source = timeline.clone();
    let mut linked = BTreeMap::new();
    for clip in &fragment_timeline.clips {
        let Some(root_track_id) = source.resolve_root_track_id(&clip.track_id) else {
            continue;
        };
        if let Some(params) = source.extract_linked_params_from_root_range(
            &root_track_id,
            clip.start_sec,
            clip.length_sec,
        ) {
            linked.insert(clip.id.clone(), params);
        }
    }

    Ok(ProjectFragment {
        version: 2,
        kind: ProjectFragmentKind::Clips,
        source_project_name,
        timeline: fragment_timeline,
        linked_params_by_clip: linked,
    })
}

pub fn build_track_fragment(
    timeline: &TimelineState,
    track_ids: &[String],
    source_project_name: String,
) -> Result<ProjectFragment, String> {
    if track_ids.is_empty() {
        return Err(ErrorCode::NoTracksSelected.code().to_string());
    }

    let selected_track_ids = expand_track_ids_with_ancestors_and_descendants(timeline, track_ids);
    let tracks = ordered_selected_tracks(timeline, &selected_track_ids);
    if tracks.is_empty() {
        return Err(ErrorCode::TrackNotFound.code().to_string());
    }

    let mut fragment_timeline = minimal_timeline_shell(timeline);
    fragment_timeline.tracks = tracks;
    fragment_timeline.clips = timeline
        .clips
        .iter()
        .filter(|clip| selected_track_ids.contains(&clip.track_id))
        .cloned()
        .map(|mut clip| {
            clip.clear_waveform_preview_caches();
            clip
        })
        .collect();
    fragment_timeline.project_sec = max_clip_end_sec(&fragment_timeline).max(4.0).ceil();
    fragment_timeline.next_track_order = fragment_timeline.tracks.len() as i32 + 1;

    for (root_id, params) in &timeline.params_by_root_track {
        if selected_track_ids.contains(root_id) {
            fragment_timeline
                .params_by_root_track
                .insert(root_id.clone(), params.clone());
        }
    }

    Ok(ProjectFragment {
        version: 2,
        kind: ProjectFragmentKind::Tracks,
        source_project_name,
        timeline: fragment_timeline,
        linked_params_by_clip: BTreeMap::new(),
    })
}

pub fn build_project_fragment(
    timeline: TimelineState,
    source_project_name: String,
) -> ProjectFragment {
    let mut fragment_timeline = timeline;
    for clip in &mut fragment_timeline.clips {
        clip.clear_waveform_preview_caches();
    }
    fragment_timeline.project_sec = max_clip_end_sec(&fragment_timeline).max(4.0).ceil();
    ProjectFragment {
        version: 2,
        kind: ProjectFragmentKind::Project,
        source_project_name,
        timeline: fragment_timeline,
        linked_params_by_clip: BTreeMap::new(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FragmentTrackPlacement {
    /// Append every imported root track at the end of the current track list.
    /// Used by track/project paste and by "Paste as New Tracks".
    AppendAtEnd,
    /// Preserve the relative order of the source clip tracks starting at the
    /// currently selected track. Missing target tracks are created as roots
    /// at the end of the display order.
    SelectedTracksRelative,
}

#[derive(Debug, Clone, Copy)]
pub struct FragmentMergeOptions {
    /// When set, the earliest imported clip is shifted to this absolute
    /// timeline position. Relative clip spacing is preserved.
    pub anchor_sec: Option<f64>,
    pub track_placement: FragmentTrackPlacement,
}

#[derive(Debug, Clone, Default)]
pub struct FragmentMergeResult {
    pub created_track_ids: Vec<String>,
    pub created_clip_ids: Vec<String>,
    pub imported_track_count: usize,
    pub imported_clip_count: usize,
}

/// Writes the shifted bulk parameters into the target root track by range (copy semantics):
/// only `[start, start+len)` is overwritten, other ranges keep their parameter lines; missing
/// range is filled with defaults. `pitch_orig` is carried too (the analysis baseline travels
/// with the curve, so no re-analysis is needed after paste).
fn apply_shifted_params_range(
    timeline: &mut TimelineState,
    root_track_id: &str,
    shifted: &crate::state::TrackParamsState,
    start_sec: f64,
    length_sec: f64,
    kind: SynthPipelineKind,
) {
    timeline.ensure_params_for_root(root_track_id);
    let fp = timeline.frame_period_ms().max(0.1);
    // Same arithmetic as the fragment's own **placement** window on the grid (`frame_grid`): write
    // exactly the frames the pasted fragment occupies (`floor`+`ceil` was one frame early).
    let (start_frame, end_frame) =
        hifishifter_kernel::frame_grid::clip_frame_window(start_sec, length_sec, fp);
    let frame_count = end_frame - start_frame;
    let Some(entry) = timeline.params_by_root_track.get_mut(root_track_id) else {
        return;
    };

    fn write_shifted_range(
        dst: &mut Vec<f32>,
        src: &[f32],
        start_frame: usize,
        frame_count: usize,
        default: f32,
    ) {
        if dst.len() < start_frame + frame_count {
            dst.resize(start_frame + frame_count, default);
        }
        for offset in 0..frame_count {
            let idx = start_frame + offset;
            dst[idx] = src.get(idx).copied().unwrap_or(default);
        }
    }

    write_shifted_range(
        &mut entry.pitch_orig,
        &shifted.pitch_orig,
        start_frame,
        frame_count,
        0.0,
    );
    if shifted.pitch_edit_user_modified && shifted.pitch_edit.iter().any(|v| *v != 0.0) {
        write_shifted_range(
            &mut entry.pitch_edit,
            &shifted.pitch_edit,
            start_frame,
            frame_count,
            0.0,
        );
        entry.pitch_edit_user_modified = true;
    }
    write_shifted_range(
        &mut entry.tension_edit,
        &shifted.tension_edit,
        start_frame,
        frame_count,
        0.0,
    );
    for (key, curve) in entry.extra_curves.iter_mut() {
        let default_value =
            hifishifter_kernel::renderer::common_params::automation_curve_pad_value(kind, key);
        let src = shifted
            .extra_curves
            .get(key)
            .cloned()
            .unwrap_or_else(|| vec![default_value; frame_count]);
        write_shifted_range(curve, &src, start_frame, frame_count, default_value);
    }
    // Extra keys present in the source entry but not in the target: fill them in.
    for (key, src_curve) in shifted.extra_curves.iter() {
        if entry.extra_curves.contains_key(key) {
            continue;
        }
        let default_value =
            hifishifter_kernel::renderer::common_params::automation_curve_pad_value(kind, key);
        let mut curve = Vec::new();
        write_shifted_range(
            &mut curve,
            src_curve,
            start_frame,
            frame_count,
            default_value,
        );
        entry.extra_curves.insert(key.clone(), curve);
    }
}

fn push_cloned_track(
    timeline: &mut TimelineState,
    source: &Track,
    parent_id: Option<String>,
) -> String {
    let id = new_id("track");
    let order = timeline.next_track_order;
    timeline.next_track_order += 1;

    let mut track = source.clone();
    track.id = id.clone();
    track.parent_id = parent_id;
    track.order = order;
    timeline.tracks.push(track);
    id
}

/// Track display order of the current timeline: roots by order, children DFS after their
/// parent, matching `build_track_payload` and the UI.
fn display_track_order(timeline: &TimelineState) -> Vec<String> {
    let mut by_parent: HashMap<Option<&str>, Vec<&Track>> = HashMap::new();
    for track in &timeline.tracks {
        by_parent
            .entry(track.parent_id.as_deref())
            .or_default()
            .push(track);
    }
    for siblings in by_parent.values_mut() {
        siblings.sort_by_key(|track| track.order);
    }

    fn walk(
        track: &Track,
        by_parent: &HashMap<Option<&str>, Vec<&Track>>,
        out: &mut Vec<String>,
        depth: u32,
    ) {
        // Depth guard against cycles in malformed data.
        if depth > 64 {
            return;
        }
        out.push(track.id.clone());
        if let Some(children) = by_parent.get(&Some(track.id.as_str())) {
            for child in children {
                walk(child, by_parent, out, depth + 1);
            }
        }
    }

    let mut out = Vec::with_capacity(timeline.tracks.len());
    if let Some(roots) = by_parent.get(&None::<&str>) {
        for root in roots {
            walk(root, &by_parent, &mut out, 0);
        }
    }
    out
}

/// Tracks in the source fragment that actually carry clips, in display order.
fn clip_tracks_in_display_order(source_timeline: &TimelineState) -> Vec<&Track> {
    let clip_track_ids: BTreeSet<&str> = source_timeline
        .clips
        .iter()
        .map(|clip| clip.track_id.as_str())
        .collect();
    if clip_track_ids.is_empty() {
        return Vec::new();
    }
    display_track_order(source_timeline)
        .into_iter()
        .filter(|id| clip_track_ids.contains(id.as_str()))
        .filter_map(|id| source_timeline.tracks.iter().find(|track| track.id == id))
        .collect()
}

/// Appends a new root track (display order) cloning the source track's metadata. `order` is
/// `max(next_track_order, existing root order + 1)`: orders may be sparse, so the monotonic
/// counter is not necessarily above the max root order and could land mid-sequence.
fn push_track_at_display_end(timeline: &mut TimelineState, source: &Track) -> String {
    let max_root_order = timeline
        .tracks
        .iter()
        .filter(|track| track.parent_id.is_none())
        .map(|track| track.order)
        .max()
        .unwrap_or(0);
    let order = timeline.next_track_order.max(max_root_order + 1);
    timeline.next_track_order = order + 1;

    let id = new_id("track");
    let mut track = source.clone();
    track.id = id.clone();
    track.parent_id = None;
    track.order = order;
    timeline.tracks.push(track);
    id
}

fn remap_group_id(group_map: &mut HashMap<String, String>, old_group_id: &str) -> String {
    group_map
        .entry(old_group_id.to_string())
        .or_insert_with(|| new_id("group"))
        .clone()
}

/// Merge `fragment` into `timeline`. All imported IDs are remapped so the
/// operation is safe to repeat and never collides with existing objects.
pub fn merge_project_fragment(
    timeline: &mut TimelineState,
    fragment: &ProjectFragment,
    options: FragmentMergeOptions,
) -> Result<FragmentMergeResult, String> {
    let source_timeline = &fragment.timeline;
    if source_timeline.tracks.is_empty() && source_timeline.clips.is_empty() {
        return Ok(FragmentMergeResult::default());
    }

    let min_start = source_timeline
        .clips
        .iter()
        .map(|clip| clip.start_sec)
        .fold(f64::INFINITY, f64::min);
    let time_offset_sec = if min_start.is_finite() {
        options
            .anchor_sec
            .map(|anchor| anchor - min_start)
            .unwrap_or(0.0)
    } else {
        0.0
    };

    let mut track_id_map: HashMap<String, String> = HashMap::new();
    let source_tracks = source_timeline.tracks.clone();
    // Target track ids that existed before merging: pasting into an existing track merges
    // parameters by range (copy semantics); a newly created track gets them wholesale.
    let pre_existing_track_ids: std::collections::HashSet<String> = timeline
        .tracks
        .iter()
        .map(|track| track.id.clone())
        .collect();

    let mut source_roots: Vec<&Track> = source_tracks
        .iter()
        .filter(|track| track.parent_id.is_none())
        .collect();
    source_roots.sort_by_key(|track| track.order);

    match options.track_placement {
        FragmentTrackPlacement::AppendAtEnd => {
            for root in &source_roots {
                let new_id = push_cloned_track(timeline, root, None);
                track_id_map.insert(root.id.clone(), new_id);
            }
            for source in source_tracks
                .iter()
                .filter(|track| track.parent_id.is_some())
            {
                let Some(mapped_parent) = source
                    .parent_id
                    .as_ref()
                    .and_then(|parent| track_id_map.get(parent).cloned())
                else {
                    continue;
                };
                let new_id = push_cloned_track(timeline, source, Some(mapped_parent));
                track_id_map.insert(source.id.clone(), new_id);
            }
        }
        FragmentTrackPlacement::SelectedTracksRelative => {
            // Paste semantics: start target = the selected track; multi-track sources extend
            // downward in display order; missing targets become new root tracks. The mapping uses
            // display order (tree DFS, siblings by order); Vec indices misalign after reordering.
            let clip_tracks = clip_tracks_in_display_order(source_timeline);
            let mut display_order = display_track_order(timeline);
            let selected_index = timeline
                .selected_track_id
                .as_ref()
                .and_then(|selected| display_order.iter().position(|id| id == selected))
                .unwrap_or(0);

            for (offset, source_track) in clip_tracks.iter().enumerate() {
                let mapped_id = match display_order.get(selected_index + offset) {
                    Some(existing_id) => existing_id.clone(),
                    None => {
                        let new_id = push_track_at_display_end(timeline, source_track);
                        display_order.push(new_id.clone());
                        new_id
                    }
                };
                track_id_map.insert(source_track.id.clone(), mapped_id);
            }

            // Parameters are keyed by source root track. An unmapped root (clips on a child track)
            // goes to the target root of its first clip-bearing descendant.
            for source_root_id in source_timeline.params_by_root_track.keys() {
                if track_id_map.contains_key(source_root_id) {
                    continue;
                }
                let target_root = clip_tracks
                    .iter()
                    .find(|track| {
                        source_timeline.resolve_root_track_id(&track.id).as_deref()
                            == Some(source_root_id.as_str())
                    })
                    .and_then(|track| track_id_map.get(&track.id).cloned())
                    .and_then(|mapped| timeline.resolve_root_track_id(&mapped));
                if let Some(target_root) = target_root {
                    track_id_map.insert(source_root_id.clone(), target_root);
                }
            }
        }
    }

    let mut clip_id_map: HashMap<String, String> = HashMap::new();
    let mut group_id_map: HashMap<String, String> = HashMap::new();
    let mut created_clip_ids = Vec::new();

    for source_clip in &source_timeline.clips {
        let Some(mapped_track_id) = track_id_map.get(&source_clip.track_id).cloned() else {
            continue;
        };
        let mut clip = source_clip.clone();
        clip.reconcile_legacy_fade_fields();
        clip.id = new_id("clip");
        clip.track_id = mapped_track_id;
        clip.group_id = source_clip
            .group_id
            .as_ref()
            .map(|group| remap_group_id(&mut group_id_map, group));
        clip.start_sec = (clip.start_sec + time_offset_sec).max(0.0);
        // Materialize Take projections first, then clear waveform caches; reversed, normalize_takes
        // writes stale Take previews back into the projection and the fragment carries big data.
        clip.normalize_takes();
        clip.clear_waveform_preview_caches();
        clip.remap_take_ids();

        let created_id = clip.id.clone();
        clip_id_map.insert(source_clip.id.clone(), created_id.clone());
        timeline.ensure_project_end_sec(clip_end_sec(&clip));
        timeline.clips.push(clip);
        created_clip_ids.push(created_id);
    }

    for (source_root_id, params) in &source_timeline.params_by_root_track {
        if let Some(mapped_root_id) = track_id_map.get(source_root_id) {
            // Shift bulk parameters with the clips: the paste anchor shifted clips by
            // time_offset_sec, so global curves shift by the same frames.
            let kind = source_tracks
                .iter()
                .find(|track| &track.id == source_root_id)
                .map(|track| SynthPipelineKind::from_track_algo(&track.pitch_analysis_algo))
                .unwrap_or(SynthPipelineKind::WorldVocoder);
            let delta_frames =
                (time_offset_sec * 1000.0 / params.frame_period_ms.max(0.1)).round() as isize;
            let shifted = shift_track_params_for_merge(params, delta_frames, kind);
            if pre_existing_track_ids.contains(mapped_root_id) {
                // Pasting into an existing track: range-limited merge (copy semantics); only the
                // pasted clip's range is overwritten.
                let pasted_spans: Vec<(f64, f64)> = clip_id_map
                    .values()
                    .filter_map(|new_id| timeline.clips.iter().find(|clip| clip.id == *new_id))
                    .filter(|clip| {
                        timeline.resolve_root_track_id(&clip.track_id).as_deref()
                            == Some(mapped_root_id.as_str())
                    })
                    .map(|clip| (clip.start_sec, clip.length_sec))
                    .collect();
                for (start_sec, length_sec) in pasted_spans {
                    apply_shifted_params_range(
                        timeline,
                        mapped_root_id,
                        &shifted,
                        start_sec,
                        length_sec,
                        kind,
                    );
                }
            } else {
                timeline
                    .params_by_root_track
                    .insert(mapped_root_id.clone(), shifted);
            }
            // Full-track fragments carry pitch_orig/pitch_edit. Ensure the
            // target root is in compose mode so those curves actually render.
            if params.pitch_edit_user_modified {
                if let Some(track) = timeline
                    .tracks
                    .iter_mut()
                    .find(|track| track.id == *mapped_root_id)
                {
                    track.compose_enabled = true;
                }
            }
        }
    }

    for (source_clip_id, linked_params) in &fragment.linked_params_by_clip {
        let Some(mapped_clip_id) = clip_id_map.get(source_clip_id) else {
            continue;
        };
        let Some(mapped_clip) = timeline
            .clips
            .iter()
            .find(|clip| clip.id == *mapped_clip_id)
        else {
            continue;
        };
        let Some(root_track_id) = timeline.resolve_root_track_id(&mapped_clip.track_id) else {
            continue;
        };
        timeline.apply_linked_params_to_root_range(
            &root_track_id,
            mapped_clip.start_sec,
            linked_params,
        );
    }

    for disabled_group in &source_timeline.disabled_group_ids {
        if let Some(mapped) = group_id_map.get(disabled_group).cloned() {
            timeline.disabled_group_ids.insert(mapped);
        }
    }

    let created_track_ids: Vec<String> = source_tracks
        .iter()
        .filter_map(|track| track_id_map.get(&track.id).cloned())
        .collect();

    if let Some(first_created_clip_id) = created_clip_ids.first() {
        timeline.selected_clip_id = Some(first_created_clip_id.clone());
        if let Some(clip) = timeline
            .clips
            .iter()
            .find(|clip| clip.id == *first_created_clip_id)
        {
            timeline.selected_track_id = Some(clip.track_id.clone());
            timeline.playhead_sec = clip.start_sec;
        }
    } else if let Some(first_mapped_track_id) = source_tracks
        .first()
        .and_then(|track| track_id_map.get(&track.id).cloned())
    {
        timeline.selected_track_id = Some(first_mapped_track_id);
    }

    let imported_track_count = track_id_map.values().collect::<BTreeSet<_>>().len();
    let imported_clip_count = created_clip_ids.len();
    // Normalize the track / level changes from merging (Vec order == display order).
    timeline.normalize_track_vec();
    Ok(FragmentMergeResult {
        created_track_ids,
        created_clip_ids,
        imported_track_count,
        imported_clip_count,
    })
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod ts_port;
