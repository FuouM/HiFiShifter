// Silence detection commands.
//
// - `analyze_clip_silence`: dry-run analysis for the live preview in the settings dialog;
//   changes no state.
// - `remove_clip_silence`: analyze (lock-free), then within one undo checkpoint split, delete,
//   close the gaps and fade the cut edges (`TimelineState::apply_silence_removal`), update the
//   engine and schedule pitch re-analysis for the affected root tracks.
//
// Analysis runs WITHOUT the timeline lock (decoding is slow IO): the entry point snapshots the
// needed Clip/Take metadata under a short lock, then decodes each Take.

use hifishifter_kernel::sync::MutexExt;
use tauri::State;

use crate::state::{AppState, SilenceRemovalAction};
use hifishifter_kernel::models::{
    ClipSilenceReportPayload, RemoveSilenceResultPayload, SilenceAnalyzeResultPayload,
    SilenceDetectOptionsPayload, TimelineStatePayload,
};
pub(crate) use hifishifter_kernel::silence_detect::analyze_clips_for_timeline;

fn analyze_clips(
    state: &State<'_, AppState>,
    clip_ids: &[String],
    options: &SilenceDetectOptionsPayload,
) -> Vec<ClipSilenceReportPayload> {
    let timeline = state.timeline.lock_or_recover().clone();
    analyze_clips_for_timeline(&timeline, clip_ids, options)
}

/// Silence detection (dry run): returns a silent-interval report per Clip, changes no state.
pub(super) fn analyze_clip_silence(
    state: State<'_, AppState>,
    clip_ids: Vec<String>,
    options: SilenceDetectOptionsPayload,
) -> SilenceAnalyzeResultPayload {
    SilenceAnalyzeResultPayload {
        ok: true,
        reports: analyze_clips(&state, &clip_ids, &options),
    }
}

/// Silence removal: analyze, then split, delete, close gaps and fade edges in one undo checkpoint.
pub(super) fn remove_clip_silence(
    state: State<'_, AppState>,
    clip_ids: Vec<String>,
    options: SilenceDetectOptionsPayload,
) -> RemoveSilenceResultPayload {
    // 1) Analyze first (lock-free).
    let reports = analyze_clips(&state, &clip_ids, &options);

    let action = match options.action.as_str() {
        "keep" => SilenceRemovalAction::Keep,
        "split" => SilenceRemovalAction::Split,
        _ => SilenceRemovalAction::Close,
    };
    let link = state.ui_settings_snapshot().lock_param_lines;

    // 2) Build the transform plan (only Clips that analyzed fine and have silent regions).
    let per_clip: Vec<(String, Vec<(f64, f64)>)> = reports
        .iter()
        .filter(|r| r.ok && !r.regions.is_empty())
        .map(|r| {
            (
                r.clip_id.clone(),
                r.regions.iter().map(|g| (g.start_sec, g.end_sec)).collect(),
            )
        })
        .collect();

    // 3) Do all geometry transforms within one checkpoint.
    let mut tl = state.timeline.lock_or_recover();
    state.checkpoint_timeline(&tl, crate::state::HistoryOp::DeleteSilence);
    let outcome = tl.apply_silence_removal(
        &per_clip,
        action,
        options.delete_silent_clips,
        options.cut_fade_ms.max(0.0) / 1000.0,
        link,
    );
    let timeline_payload: TimelineStatePayload = state.publish_edit_with_project(&tl);
    drop(tl);

    // 4) Schedule pitch re-analysis for the affected root tracks.
    for root_id in &outcome.touched_root_track_ids {
        hifishifter_kernel::pitch_analysis::maybe_schedule_pitch_orig(&state.timeline, root_id);
    }

    RemoveSilenceResultPayload {
        ok: true,
        timeline: timeline_payload,
        reports,
        kept_clip_ids: outcome.kept_clip_ids,
        removed_clip_ids: outcome.removed_clip_ids,
    }
}
