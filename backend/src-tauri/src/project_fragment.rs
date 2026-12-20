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

/// 批量参数（Tracks/Project fragment 整体携带的全局曲线）随粘贴锚点平移：
/// merge 会把 clips 平移 `time_offset_sec`，曲线必须同步平移——否则粘贴后
/// 的 clip 丢失/错位参数线（曲线留在源位置）。头部不足处补参数默认值；
/// 负向平移截掉越界头部。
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
    // 合并记录只引用 Clip/Take 身份，不随参数帧平移。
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
    // 源 timeline 的 Vec 顺序 == 显示顺序（normalize_track_vec 不变式）：
    // 过滤保持相对顺序即可，按 order 重排反而会把不同层级的轨道交错
    //（子轨道与根轨道的同级序号空间相互独立）。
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
        return Err("no_clips_selected".to_string());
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
        return Err("no_tracks_selected".to_string());
    }

    let selected_track_ids = expand_track_ids_with_ancestors_and_descendants(timeline, track_ids);
    let tracks = ordered_selected_tracks(timeline, &selected_track_ids);
    if tracks.is_empty() {
        return Err("track_not_found".to_string());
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

/// 把平移后的批量参数按范围覆写进目标根轨道（复制语义）：只覆盖
/// `[start, start+len)` 区间，目标轨道其他区间的既有参数线保持不动；
/// 范围不足处补参数默认值。`pitch_orig` 一并携带（复制轨道的分析基线
/// 随曲线走，避免粘贴后必须重分析才有导出基线）。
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
    // 与片段在栅格上的**定位**窗口同一算式（`frame_grid`）：粘贴进来的片段自己占哪
    // 几帧，就写哪几帧。此前 `floor`+`ceil` 比片段自己的窗口整体早一帧 —— 开头多写
    // 一帧邻居的数据、末尾漏掉片段自己的最后一帧。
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
    // 源 entry 有而目标没有的 extra key：补齐写入。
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

/// 当前时间线的轨道显示顺序：根轨道按 order，子轨道 DFS 跟随父轨道，
/// 与 `build_track_payload` / UI 的顺序一致。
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
        // 深度护栏：防御异常数据构成的环。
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

/// 源片段中实际承载 clip 的轨道，按其显示顺序排列。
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

/// 在轨道列表末尾（显示顺序）新建根轨道，克隆源轨道的元数据。
/// order 取 `max(next_track_order, 现有根 order + 1)`：order 允许稀疏，
/// 单调计数器未必大于既有最大根 order，直接使用可能插进显示序列中部。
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
    // 合并前已存在的目标轨道 id：粘贴进"既有轨道"时参数走范围受限合并
    //（复制语义，不覆盖目标轨道其他区间的参数线）；粘贴进"本次新建轨道"
    // 时批量参数整体写入。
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
            // 粘贴需求语义：起始目标轨道 = 当前选中轨道；源数据包含多轨时
            // 按显示顺序向下扩展；目标轨道不足时自动新建根轨道。
            // 映射基于当前时间线的显示顺序（树形 DFS、同级按 order，与
            // build_track_payload / UI 一致）。直接用 Vec 下标会在
            // Vec 顺序 ≠ 显示顺序（拖动重排后）时错位。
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

            // 参数以源根轨道为键。未被映射的参数根（例如 clip 落在子轨道、
            // 根轨道仅作为祖先出现）落到其第一个含 clip 后代的目标根上，
            // 与旧行为（参数归并进目标根）保持等价。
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
        // 先物化 Take → 投影，再统一清波形缓存；顺序颠倒会让 normalize_takes
        // 把 Take 里残留的旧预览写回投影，清空失效并随片段携带大数据。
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
            // 批量参数与 clips 同步平移：粘贴锚点把 clips 平移了
            // time_offset_sec，全局曲线必须按同一帧数平移（否则曲线留在
            // 源位置 → 粘贴后的 clip 参数线偏移/丢失）。
            let kind = source_tracks
                .iter()
                .find(|track| &track.id == source_root_id)
                .map(|track| SynthPipelineKind::from_track_algo(&track.pitch_analysis_algo))
                .unwrap_or(SynthPipelineKind::WorldVocoder);
            let delta_frames =
                (time_offset_sec * 1000.0 / params.frame_period_ms.max(0.1)).round() as isize;
            let shifted = shift_track_params_for_merge(params, delta_frames, kind);
            if pre_existing_track_ids.contains(mapped_root_id) {
                // 粘贴进既有轨道：范围受限合并（复制语义）——只覆盖本次粘贴
                // clip 的区间，目标轨道其他区间的既有参数线保持不动
                //（wholesale 覆盖会把源曲线平移后整体替换，破坏目标轨道上
                // 其他 clip 的参数线）。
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
    // 合并产生的轨道/层级变更统一归一化（Vec 顺序 == 显示顺序）。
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
