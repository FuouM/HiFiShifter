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

use hifishifter_kernel::error_code::ErrorCode;
use hifishifter_kernel::sync::MutexExt;
use std::collections::HashSet;

use tauri::State;

use crate::state::{AppState, SilenceRemovalAction, TimelineState};
use hifishifter_kernel::models::{
    ClipSilenceReportPayload, RemoveSilenceResultPayload, SilenceAnalyzeResultPayload,
    SilenceDetectOptionsPayload, SilenceRegionPayload, TimelineStatePayload,
};

/// Detection options payload -> analysis options.
fn detect_options(p: &SilenceDetectOptionsPayload) -> crate::silence_detect::SilenceDetectOptions {
    crate::silence_detect::SilenceDetectOptions {
        use_peak: p.method == "peak",
        use_note_blocks: p.method == "note_blocks",
        threshold_db: p.threshold_db,
        adaptive: p.adaptive,
        min_silence_ms: p.min_silence_ms.max(0.0),
        min_sound_ms: p.min_sound_ms.max(0.0),
        padding_ms: p.padding_ms.max(0.0),
    }
}

/// Metadata snapshot of a Clip to analyze (avoids holding the lock while decoding).
struct ClipMeta {
    clip_id: String,
    clip: crate::state::Clip,
    clip_start_sec: f64,
    clip_length_sec: f64,
    /// (source_path, source_start, source_end, rate, reversed, loop)
    takes: Vec<(String, f64, f64, f64, bool, bool)>,
    note_takes: Vec<crate::state::ClipTake>,
}

fn snapshot_clips(tl: &TimelineState, clip_ids: &[String], all_takes: bool) -> Vec<ClipMeta> {
    let mut metas = Vec::with_capacity(clip_ids.len());
    for clip_id in clip_ids {
        let Some(clip) = tl.clips.iter().find(|c| c.id == *clip_id) else {
            continue;
        };
        let clip_rate = if clip.clip_playback_rate.is_finite() && clip.clip_playback_rate > 1e-6 {
            clip.clip_playback_rate as f64
        } else {
            1.0
        };
        let note_takes: Vec<crate::state::ClipTake> = if all_takes {
            clip.takes.clone()
        } else {
            vec![clip.active_take().clone()]
        };
        let takes: Vec<&crate::state::ClipTake> = if all_takes {
            clip.takes.iter().collect()
        } else {
            vec![clip.active_take()]
        };
        let mut take_rows = Vec::new();
        for take in takes {
            let Some(path) = take.source_path.as_deref() else {
                continue;
            };
            if path.trim().is_empty() {
                continue;
            }
            let take_rate = if take.playback_rate.is_finite() && take.playback_rate > 1e-6 {
                take.playback_rate as f64
            } else {
                1.0
            };
            take_rows.push((
                path.to_string(),
                take.source_start_sec,
                take.source_end_sec,
                clip_rate * take_rate,
                take.reversed,
                take.loop_enabled,
            ));
        }
        metas.push(ClipMeta {
            clip_id: clip.id.clone(),
            clip: clip.clone(),
            clip_start_sec: clip.start_sec,
            clip_length_sec: clip.length_sec,
            takes: take_rows,
            note_takes,
        });
    }
    metas
}

/// Merges two ascending interval lists (union; overlapping/touching intervals are merged).
fn merge_region_lists(a: Vec<(f64, f64)>, b: Vec<(f64, f64)>) -> Vec<(f64, f64)> {
    let mut all: Vec<(f64, f64)> = a.into_iter().chain(b).collect();
    all.sort_by(|x, y| x.0.partial_cmp(&y.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut merged: Vec<(f64, f64)> = Vec::with_capacity(all.len());
    for (s, e) in all {
        match merged.last_mut() {
            Some(last) if s <= last.1 + 1e-4 => last.1 = last.1.max(e),
            _ => merged.push((s, e)),
        }
    }
    merged
}

/// Silence analysis on a timeline snapshot (lock-free, no state change); shared by the MCP draft
/// and the GUI.
pub(crate) fn analyze_clips_for_timeline(
    timeline: &TimelineState,
    clip_ids: &[String],
    options: &SilenceDetectOptionsPayload,
) -> Vec<ClipSilenceReportPayload> {
    let opts = detect_options(options);
    let metas = snapshot_clips(timeline, clip_ids, options.sync_all_takes);
    let mut reports = Vec::with_capacity(clip_ids.len());
    let mut reported = HashSet::new();
    for meta in &metas {
        reported.insert(meta.clip_id.clone());
        if meta.takes.is_empty() {
            reports.push(ClipSilenceReportPayload {
                clip_id: meta.clip_id.clone(),
                ok: false,
                message: Some(ErrorCode::NoAudioSource.code().to_string()),
                fully_silent: false,
                total_silent_sec: 0.0,
                regions: Vec::new(),
            });
            continue;
        }
        let mut union: Vec<(f64, f64)> = Vec::new();
        let mut error: Option<String> = None;
        if opts.use_note_blocks {
            if meta.note_takes.is_empty() {
                error = Some("note_blocks_empty".to_string());
            } else {
                for take in &meta.note_takes {
                    match crate::silence_detect::analyze_note_block_silence(&meta.clip, take, &opts)
                    {
                        Ok(regions) => union = merge_region_lists(union, regions),
                        Err(msg) => {
                            error = Some(msg);
                            break;
                        }
                    }
                }
            }
        } else {
            for (path, ss, se, rate, reversed, loop_enabled) in &meta.takes {
                match crate::silence_detect::analyze_take_silence(
                    path,
                    *ss,
                    *se,
                    *rate,
                    *reversed,
                    *loop_enabled,
                    meta.clip_start_sec,
                    meta.clip_length_sec,
                    &opts,
                ) {
                    Ok(regions) => union = merge_region_lists(union, regions),
                    Err(msg) => {
                        error = Some(msg);
                        break;
                    }
                }
            }
        }
        if let Some(msg) = error {
            reports.push(ClipSilenceReportPayload {
                clip_id: meta.clip_id.clone(),
                ok: false,
                message: Some(msg),
                fully_silent: false,
                total_silent_sec: 0.0,
                regions: Vec::new(),
            });
            continue;
        }
        let total = union.iter().map(|(s, e)| (e - s).max(0.0)).sum();
        // Padding shrinks a fully silent interval by pad seconds at both ends, so the "fully
        // silent" test must include pad in the tolerance or fully_silent is never true.
        let pad = (opts.padding_ms / 1000.0).max(0.0);
        reports.push(ClipSilenceReportPayload {
            clip_id: meta.clip_id.clone(),
            ok: true,
            message: None,
            fully_silent: union
                .first()
                .is_some_and(|(s, _)| *s <= meta.clip_start_sec + pad + 1e-4)
                && union.last().is_some_and(|(_, e)| {
                    *e >= meta.clip_start_sec + meta.clip_length_sec - pad - 1e-4
                }),
            total_silent_sec: total,
            regions: union
                .into_iter()
                .map(|(s, e)| SilenceRegionPayload {
                    start_sec: s,
                    end_sec: e,
                })
                .collect(),
        });
    }
    // Clip ids that cannot be found (e.g. deleted by a concurrent edit): add a report so reports
    // match clip_ids one to one and the frontend never silently misses one.
    for clip_id in clip_ids {
        if reported.insert(clip_id.clone()) {
            reports.push(ClipSilenceReportPayload {
                clip_id: clip_id.clone(),
                ok: false,
                message: Some(ErrorCode::SourceMissing.code().to_string()),
                fully_silent: false,
                total_silent_sec: 0.0,
                regions: Vec::new(),
            });
        }
    }
    reports
}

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
