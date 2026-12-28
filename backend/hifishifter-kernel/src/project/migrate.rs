//! Ordered legacy-data migration steps run when a project is loaded and when a timeline
//! becomes session-ready.
//!
//! Design notes: docs/backend/hifishifter-kernel/project.md

use super::format::ProjectFile;
use super::paths::resolve_source_paths_on_open;
use crate::state::TimelineState;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// One migration step: edits the timeline in place; `version` is the project file version the
/// data was written with. A step that only applies below some version gates itself.
type Step = fn(&mut TimelineState, u32);

/// A load step also books what it changed.
type LoadStep = fn(&mut TimelineState, u32, &mut LoadMigrationReport);

/// Steps of `load_project_file`, in order (shared by JSON and MessagePack).
const LOAD_STEPS: &[LoadStep] = &[
    |tl, version, _| normalize_takes(tl, version),
    |tl, version, report| report.migrated_legacy_gain_layers = split_gain_layers(tl, version),
    |tl, version, report| {
        let before = legacy_curve_alias_count(tl);
        migrate_common_param_curves(tl, version);
        report.removed_legacy_curve_aliases = before.saturating_sub(legacy_curve_alias_count(tl));
    },
    |tl, _, report| report.cleared_legacy_dense_pitch_edit_curves = clear_dense_pitch_edit(tl),
    |tl, version, report| {
        report.enabled_legacy_breath_separation_tracks =
            tl.migrate_legacy_breath_separation(version);
    },
    |tl, version, _| restore_derived_clip_fields(tl, version),
    |tl, _, report| report.repaired_source_windows = repair_clip_source_windows(tl),
    |tl, version, _| sync_takes_from_flat(tl, version),
];

/// Steps of `finalize_timeline_for_session` after the source paths are resolved, in order.
/// `normalize_takes`, `split_legacy_gain`, `migrate_common_param_curves`,
/// `separate_legacy_breath` and `sync_takes_from_flat` also appear in `LOAD_STEPS`: this list
/// is the only one that sees `-UNDO` snapshots (they never pass through `load_project_file`),
/// so the repeated steps cannot move to one side without changing one of the two entry points.
const SESSION_STEPS: &[Step] = &[
    fix_open_ended_source_end,
    default_loop_for_audio_clips,
    normalize_nonloop_windows,
    sync_takes_from_flat,
    split_legacy_gain,
    normalize_takes,
    migrate_common_param_curves,
    separate_legacy_breath,
    normalize_curve_storage_windows,
    normalize_track_order_and_tempo_map,
    populate_file_metadata,
    sync_takes_from_flat,
    clear_untrusted_channel_seals,
];

/// Counts describing what the load-boundary migration changed in a project.
///
/// Serialized into `normalization_receipts` so the numbers an agent reads
/// explain the warning difference between the file and the normalized
/// timeline (R2-05).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct LoadMigrationReport {
    pub cleared_legacy_dense_pitch_edit_curves: usize,
    pub removed_legacy_curve_aliases: usize,
    pub removed_orphan_param_blocks: usize,
    pub retained_param_blocks: usize,
    pub migrated_legacy_gain_layers: usize,
    pub enabled_legacy_breath_separation_tracks: usize,
    pub repaired_source_windows: usize,
}

impl LoadMigrationReport {
    /// True when any load-boundary migration changed the timeline.
    pub fn changed_anything(&self) -> bool {
        self.cleared_legacy_dense_pitch_edit_curves > 0
            || self.removed_legacy_curve_aliases > 0
            || self.removed_orphan_param_blocks > 0
            || self.migrated_legacy_gain_layers > 0
            || self.enabled_legacy_breath_separation_tracks > 0
            || self.repaired_source_windows > 0
    }
}

/// Load migration shared by all on-disk forms (JSON and MessagePack follow the same rules).
pub(super) fn apply_load_migrations(mut pf: ProjectFile) -> (ProjectFile, LoadMigrationReport) {
    let mut report = LoadMigrationReport::default();
    let blocks_before = param_block_count(&pf.timeline);
    for step in LOAD_STEPS {
        step(&mut pf.timeline, pf.version, &mut report);
    }
    let blocks_after = param_block_count(&pf.timeline);
    report.removed_orphan_param_blocks = blocks_before.saturating_sub(blocks_after);
    report.retained_param_blocks = blocks_after;
    (pf, report)
}

fn param_block_count(timeline: &TimelineState) -> usize {
    timeline
        .params_by_root_track
        .values()
        .map(|entry| entry.param_block_edits.blocks.len())
        .sum()
}

fn legacy_curve_alias_count(timeline: &crate::state::TimelineState) -> usize {
    fn count(curves: &std::collections::HashMap<String, Vec<f32>>) -> usize {
        ["hifigan_volume", "dyn_edit", "dyn_orig"]
            .iter()
            .filter(|key| curves.contains_key(**key))
            .count()
    }
    let mut total: usize = timeline
        .params_by_root_track
        .values()
        .map(|entry| count(&entry.extra_curves))
        .sum();
    for clip in &timeline.clips {
        if let Some(curves) = clip.extra_curves.as_ref() {
            total += count(curves);
        }
    }
    total
}

/// Counts describing what load-time normalization changed or preserved.
///
/// Saved as a receipt next to the normalized timeline so agents can tell why a
/// reopened project reports fewer validation warnings than the file did.
pub fn timeline_normalization_receipt(
    before: &crate::state::TimelineState,
    after: &crate::state::TimelineState,
) -> serde_json::Value {
    let blocks_before = param_block_count(before);
    let blocks_after = param_block_count(after);
    let aliases_before = legacy_curve_alias_count(before);
    let aliases_after = legacy_curve_alias_count(after);
    serde_json::json!({
        "kind": "timeline_normalization",
        "removed_legacy_curve_aliases": aliases_before.saturating_sub(aliases_after),
        "retained_legacy_curve_aliases": aliases_after,
        "removed_orphan_param_blocks": blocks_before.saturating_sub(blocks_after),
        "retained_param_blocks": blocks_after,
        "reason": if aliases_before > aliases_after || blocks_before > blocks_after {
            "load_boundary_cleanup"
        } else {
            "already_normalized"
        },
    })
}

/// Merge the load-boundary [`LoadMigrationReport`] with the finalize-boundary
/// receipt into the one receipt exposed through `normalization_receipts`.
///
/// `reason` is `load_boundary_cleanup` when any counter is non-zero and
/// `already_normalized` only when everything is zero.
pub fn load_boundary_migration_receipt(
    report: &LoadMigrationReport,
    normalization: &serde_json::Value,
) -> serde_json::Value {
    let count = |key: &str| -> usize {
        normalization
            .get(key)
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as usize
    };
    let removed_legacy_curve_aliases =
        report.removed_legacy_curve_aliases + count("removed_legacy_curve_aliases");
    let removed_orphan_param_blocks =
        report.removed_orphan_param_blocks + count("removed_orphan_param_blocks");
    let retained_legacy_curve_aliases = count("retained_legacy_curve_aliases");
    let retained_param_blocks = count("retained_param_blocks");
    let changed = report.changed_anything()
        || removed_legacy_curve_aliases > 0
        || removed_orphan_param_blocks > 0;
    serde_json::json!({
        "kind": "load_boundary_migration",
        "reason": if changed {
            "load_boundary_cleanup"
        } else {
            "already_normalized"
        },
        "cleared_legacy_dense_pitch_edit_curves": report.cleared_legacy_dense_pitch_edit_curves,
        "removed_legacy_curve_aliases": removed_legacy_curve_aliases,
        "retained_legacy_curve_aliases": retained_legacy_curve_aliases,
        "removed_orphan_param_blocks": removed_orphan_param_blocks,
        "retained_param_blocks": retained_param_blocks,
        "migrated_legacy_gain_layers": report.migrated_legacy_gain_layers,
        "enabled_legacy_breath_separation_tracks": report.enabled_legacy_breath_separation_tracks,
        "repaired_source_windows": report.repaired_source_windows,
    })
}

/// Variant of [`finalize_timeline_for_session`] that also returns the
/// normalization receipt (see [`timeline_normalization_receipt`]).
pub fn finalize_timeline_for_session_with_receipt(
    timeline: crate::state::TimelineState,
    project_path: &Path,
    project_file_version: u32,
) -> (crate::state::TimelineState, Vec<String>, serde_json::Value) {
    let before = timeline.clone();
    let (after, missing) =
        finalize_timeline_for_session(timeline, project_path, project_file_version);
    let receipt = timeline_normalization_receipt(&before, &after);
    (after, missing, receipt)
}

/// Turn a freshly deserialized `TimelineState` into a session-ready form. The on-disk form
/// (project file / `-UNDO` file) differs from the runtime form (Clip media fields are a
/// projection of the active take), so every "use right after deserialization" path must go
/// through here; project open and operation-record recovery share it.
pub fn finalize_timeline_for_session(
    timeline: crate::state::TimelineState,
    project_path: &Path,
    project_file_version: u32,
) -> (crate::state::TimelineState, Vec<String>) {
    let (mut tl, missing_files) = resolve_source_paths_on_open(timeline, project_path);
    for step in SESSION_STEPS {
        step(&mut tl, project_file_version);
    }
    (tl, missing_files)
}

/// Ordering red line: normalize_clip_takes() must run before any sync_clip_takes_from_flat()
/// (the Clip media fields are only a projection of the active take; syncing first would erase
/// them). The direction is always Take to Clip.
fn normalize_takes(tl: &mut TimelineState, _version: u32) {
    tl.normalize_clip_takes();
}

/// Write the Clip projection back to the authoritative Take data.
fn sync_takes_from_flat(tl: &mut TimelineState, _version: u32) {
    tl.sync_clip_takes_from_flat();
}

/// v8 one-shot migration: the old single gain moves from the take to the item layer. Runs after
/// normalize (pre-v4 flat projects have no takes until normalize materializes one).
fn split_legacy_gain(tl: &mut TimelineState, version: u32) {
    split_gain_layers(tl, version);
}

/// Returns the number of clips whose gain moved.
fn split_gain_layers(tl: &mut TimelineState, version: u32) -> usize {
    if version >= 8 {
        return 0;
    }
    tl.clips
        .iter_mut()
        .map(|clip| usize::from(clip.migrate_legacy_gain_split()))
        .sum()
}

fn migrate_common_param_curves(tl: &mut TimelineState, _version: u32) {
    tl.migrate_legacy_common_param_curves();
}

/// The old dense format (pitch_edit a full copy of pitch_orig) is zeroed once here, not on the
/// read path (that would clear legitimate VocalShifter-imported target lines).
fn clear_dense_pitch_edit(tl: &mut TimelineState) -> usize {
    let cleared_dense = tl.migrate_legacy_dense_pitch_edit();
    if cleared_dense > 0 {
        log::info!(
            "[migrate] cleared {cleared_dense} legacy dense pitch_edit curve(s) to the 0 sentinel"
        );
    }
    cleared_dense
}

/// Tension/breath curves present but the switch off: turn the switch on (else the effect is
/// silently lost, see that function). The version number makes it run only once.
fn separate_legacy_breath(tl: &mut TimelineState, version: u32) {
    tl.migrate_legacy_breath_separation(version);
}

fn restore_derived_clip_fields(tl: &mut TimelineState, _version: u32) {
    tl.restore_derived_clip_fields();
}

/*
 * 一次性修复**已经落盘**的、没有合法解释的源窗口与循环周期。
 *
 * 覆盖三种状态（判据全在 `Clip::normalize_source_window`）：
 * - 跨度塌成零（所有回绕 / 平铺数学的周期归零）；
 * - Loop 窗口**内翻**（`source_end < source_start`，回绕方向整体反向）；
 * - `loop_period_sec` 退化到比一帧还小。
 *
 * 【为什么必须在 sync_clip_takes_from_flat 之前】那一步把 Clip 的投影写回
 * Take；先修 Clip 才能让修好的值一起投影过去。顺序反了会白修一次。
 *
 * 【为什么要在加载时做】这三种状态都是"拖一下就整窗卡死"的周期来源，而且已经
 * 被写进了用户工程。只在前端 Slip 与写入路径上加闸，修不了历史数据。
 */
fn repair_clip_source_windows(tl: &mut TimelineState) -> usize {
    let repaired_windows = tl.normalize_clip_source_windows();
    if repaired_windows > 0 {
        log::warn!(
            "[migrate] repaired {repaired_windows} degenerate clip source window(s) \
             (collapsed span, inside-out loop window, or sub-frame loop period)"
        );
    }
    repaired_windows
}

/// v3 and earlier: source_end_sec == 0.0 meant "to the end of the source file"; correct it to
/// duration_sec or length_sec. v4+ projects must not be rewritten.
fn fix_open_ended_source_end(tl: &mut TimelineState, version: u32) {
    if version < 4 {
        for clip in &mut tl.clips {
            if clip.source_end_sec == 0.0 {
                clip.source_end_sec = clip.duration_sec.unwrap_or(clip.length_sec);
            }
        }
    }
}

/// v4 migration: the "enable loop for new audio blocks" setting becomes the Loop attribute of
/// existing **audio** Clips.
fn default_loop_for_audio_clips(tl: &mut TimelineState, version: u32) {
    if version < 4 {
        let default_loop = crate::config::loop_new_clips_default();
        for clip in &mut tl.clips {
            if clip.source_path.is_some() {
                clip.loop_enabled = default_loop;
            }
        }
    }
}

/// Normalize the non-Loop stored window (all versions) + take window self-healing.
fn normalize_nonloop_windows(tl: &mut TimelineState, _version: u32) {
    for clip in &mut tl.clips {
        crate::state::normalize_nonloop_source_window(clip);
        crate::state::normalize_nonloop_all_take_windows(clip);
    }
}

/// User curve storage outlives the current project window: pad the analysis baseline to the same
/// storage window in memory (lossless; the file is only rewritten on the next explicit save).
fn normalize_curve_storage_windows(tl: &mut TimelineState, _version: u32) {
    tl.normalize_curve_storage_windows();
}

/// Normalize track order (Vec order == display order) and the Tempo Map (sort / clamp / add the
/// 0 point).
fn normalize_track_order_and_tempo_map(tl: &mut TimelineState, _version: u32) {
    tl.normalize_track_vec();
    tl.normalize_tempo_map();
}

/// Runtime file metadata (external change detection): not persisted, computed from disk now.
fn populate_file_metadata(tl: &mut TimelineState, _version: u32) {
    for clip in &mut tl.clips {
        crate::state::TimelineState::populate_clip_file_metadata(clip);
    }
}

/// Load boundary: clear historically mass-forged "user seals" (a user decision without a
/// recorded choice) so they return to "undecided"; independent of the project version.
fn clear_untrusted_channel_seals(tl: &mut TimelineState, _version: u32) {
    let cleared = tl.clear_untrusted_channel_seals();
    if cleared > 0 {
        log::info!("[open_project] cleared {cleared} fabricated channel seal(s) back to undecided");
    }
}
