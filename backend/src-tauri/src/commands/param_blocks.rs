//! 参数块命令：源域编辑集 + 派生视图。
//!
//! 职责：App 侧唯一的参数块读写入口。曲线补丁与块布局在同一事务提交。
//! 关系：内核 `param_blocks` 负责投影/合成/编辑；本文件只做锁、CAS、历史与事件。
//! 维护约束：绝不把 `ParamBlockView` 写进工程文件；它只是传输缓存。

use crate::state::AppState;
use hifishifter_kernel::param_blocks::{
    apply_curve_patches, compose_param_block_view, validate_curve_patches, ParamBlockCurvePatch,
    ParamBlockEditSet, ParamBlockView, UserParamBlock,
};
use hifishifter_kernel::sync::MutexExt;
use tauri::Emitter;

fn view_payload(
    view: &ParamBlockView,
    edits: &ParamBlockEditSet,
    curve_revision: u64,
) -> serde_json::Value {
    serde_json::json!({
        "ok": true,
        "editRevision": view.edit_revision,
        "layoutKey": view.layout_key,
        "framePeriodMs": view.frame_period_ms,
        "blocks": view.blocks,
        "orphanCount": view.orphan_count,
        "analysisPending": view.analysis_pending,
        "curveRevision": curve_revision,
        "edits": edits,
    })
}

pub(super) fn get(state: &AppState, root: &str) -> Result<serde_json::Value, String> {
    let mut timeline = state.timeline.lock_or_recover();
    if !timeline.tracks.iter().any(|track| track.id == root) {
        return Err("unknown root parameter line".into());
    }
    let frame_period_ms = timeline.frame_period_ms();
    let edits = timeline
        .params_by_root_track
        .get(root)
        .map(|params| params.param_block_edits.clone())
        .unwrap_or_default();
    let view = compose_param_block_view(&timeline, root, &edits, frame_period_ms)?;
    timeline.ensure_params_for_root(root);
    timeline
        .params_by_root_track
        .get_mut(root)
        .unwrap()
        .param_block_view = Some(view.clone());
    Ok(view_payload(
        &view,
        &edits,
        state
            .param_curve_revision
            .load(std::sync::atomic::Ordering::Acquire),
    ))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn set(
    state: &AppState,
    root: String,
    expected_edit_revision: u64,
    edits: Vec<UserParamBlock>,
    checkpoint: bool,
    patches: Vec<ParamBlockCurvePatch>,
    expected_curve_revision: Option<u64>,
    expected_geometry_signature: Option<String>,
) -> Result<serde_json::Value, String> {
    validate_curve_patches(&patches)?;
    let (view, edits_for_payload, audio_timeline, curve_revision) = {
        let mut timeline = state.timeline.lock_or_recover();
        if !timeline.tracks.iter().any(|track| track.id == root) {
            return Err("unknown root parameter line".into());
        }
        if !patches.is_empty()
            && expected_geometry_signature
                .as_deref()
                .is_some_and(|signature| {
                    signature
                        != hifishifter_kernel::pitch_analysis::build_root_pitch_layout_key(
                            &timeline, &root,
                        )
                })
        {
            return Err("Conflict: parameter geometry changed".into());
        }
        if !patches.is_empty()
            && expected_curve_revision
                != Some(
                    state
                        .param_curve_revision
                        .load(std::sync::atomic::Ordering::Acquire),
                )
        {
            return Err("Conflict: parameter curve changed".into());
        }
        let current = timeline
            .params_by_root_track
            .get(&root)
            .map(|params| params.param_block_edits.clone())
            .unwrap_or_default();
        let next = current.replace(expected_edit_revision, edits)?;
        let frame_period_ms = timeline.frame_period_ms();
        // 【块级编辑不克隆整条时间线】patches 为空时唯一要写的是目标根的块表与
        // 重组视图 —— 此前先在全局时间线锁内 `timeline.clone()`（含全部 clip /
        // take / 参数曲线，MB 级），再把克隆整体换回。拖动块期间每次 `set` 都付
        // 一次 O(工程) 深拷贝，而这条锁是所有命令与 30Hz 轮询的串行点。曲线补丁
        // 需要候选副本（`apply_curve_patches` 的返回值就是它），保留原路径。
        let audio;
        let view;
        if patches.is_empty() {
            view = compose_param_block_view(&timeline, &root, &next, frame_period_ms)?;
            if checkpoint && next.blocks != current.blocks {
                state.checkpoint_block_layout(&timeline);
            }
            timeline.ensure_params_for_root(&root);
            if let Some(params) = timeline.params_by_root_track.get_mut(&root) {
                params.param_block_edits = next.clone();
                params.param_block_view = Some(view.clone());
            }
            audio = None;
        } else {
            let mut candidate = apply_curve_patches(&timeline, &root, &patches)?;
            view = compose_param_block_view(&candidate, &root, &next, frame_period_ms)?;
            if checkpoint {
                state.checkpoint_block_layout(&timeline);
            }
            candidate.ensure_params_for_root(&root);
            if let Some(params) = candidate.params_by_root_track.get_mut(&root) {
                params.param_block_edits = next.clone();
                params.param_block_view = Some(view.clone());
            }
            *timeline = candidate;
            state.bump_timeline_version();
            audio = Some(timeline.clone());
        }
        (
            view,
            next,
            audio,
            state
                .param_curve_revision
                .load(std::sync::atomic::Ordering::Acquire),
        )
    };
    if let Some(timeline) = audio_timeline {
        state.audio_engine.update_timeline(timeline);
    }
    state.mark_project_dirty_and_retitle();
    if let Some(app) = state.app_handle.get() {
        let _ = app.emit(
            "param_block_view_updated",
            serde_json::json!({"rootTrackId":root,"view":view}),
        );
    }
    Ok(view_payload(&view, &edits_for_payload, curve_revision))
}

pub(super) fn restore_game(
    state: &AppState,
    root: String,
    ranges: Vec<hifishifter_kernel::editor::SelectionFrameRange>,
    checkpoint: bool,
) -> Result<serde_json::Value, String> {
    let (view, edits_for_payload, curve_revision) = {
        let mut timeline = state.timeline.lock_or_recover();
        if !timeline.tracks.iter().any(|track| track.id == root) {
            return Err("unknown root parameter line".into());
        }
        let current = timeline
            .params_by_root_track
            .get(&root)
            .map(|params| params.param_block_edits.clone())
            .unwrap_or_default();
        let pairs: Vec<(u32, u32)> = ranges
            .iter()
            .map(|range| {
                (
                    range.start_frame.min(u32::MAX as usize) as u32,
                    range
                        .start_frame
                        .saturating_add(range.frame_count)
                        .min(u32::MAX as usize) as u32,
                )
            })
            .collect();
        let next = hifishifter_kernel::param_blocks::editing::restore_game_block_ranges(
            &timeline,
            &root,
            &current,
            &pairs,
            timeline.frame_period_ms(),
        )?;
        let view = compose_param_block_view(&timeline, &root, &next, timeline.frame_period_ms())?;
        if checkpoint && next.blocks != current.blocks {
            state.checkpoint_block_layout(&timeline);
        }
        timeline.ensure_params_for_root(&root);
        let params = timeline.params_by_root_track.get_mut(&root).unwrap();
        params.param_block_edits = next.clone();
        params.param_block_view = Some(view.clone());
        (
            view,
            next,
            state
                .param_curve_revision
                .load(std::sync::atomic::Ordering::Acquire),
        )
    };
    state.mark_project_dirty_and_retitle();
    if let Some(app) = state.app_handle.get() {
        let _ = app.emit(
            "param_block_view_updated",
            serde_json::json!({"rootTrackId":root,"view":view}),
        );
    }
    Ok(view_payload(&view, &edits_for_payload, curve_revision))
}

#[cfg(test)]
mod tests;
