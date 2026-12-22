//! Syllable-block queries and on-demand re-analysis for Clips.

use crate::state::AppState;
use hifishifter_kernel::param_blocks::{merge_game_baseline, source_digest};
use hifishifter_kernel::pitch_analysis::syllable::{
    estimate_syllable_spans, SyllableConfig, TakeSyllableAnalysis, SYLLABLE_ALGORITHM,
    SYLLABLE_ALGORITHM_VERSION,
};
use hifishifter_kernel::pitch_analysis::{
    set_syllable_analysis_progress, SyllableAnalysisProgress,
};
use hifishifter_kernel::sync::MutexExt;
use serde::Serialize;
use tauri::State;
use tauri::{Emitter, Manager};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyllableSpanPayload {
    pub start_sec: f64,
    pub end_sec: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub midi_note: Option<f32>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipSyllableAnalysisPayload {
    pub ok: bool,
    pub clip_id: String,
    pub take_id: String,
    /// Source-domain intervals from the analysis; empty means fall back to one whole-span block.
    pub source_spans_sec: Vec<SyllableSpanPayload>,
    /// Parallel array of source notes (legacy readers only use `source_spans_sec`).
    pub source_notes: Vec<Option<f32>>,
    pub analyzed_window_sec: [f64; 2],
    pub algorithm: String,
    pub algorithm_version: u32,
    pub analyzed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root_track_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub block_layout: Option<hifishifter_kernel::param_blocks::ParamBlockView>,
}

fn payload(
    clip: &crate::state::Clip,
    take_id: &str,
    analysis: Option<&TakeSyllableAnalysis>,
    window: [f64; 2],
) -> ClipSyllableAnalysisPayload {
    let spans = analysis
        .map(|a| {
            a.source_spans_sec
                .iter()
                .map(|s| SyllableSpanPayload {
                    start_sec: s.start_sec,
                    end_sec: s.end_sec,
                    midi_note: s.midi_note,
                })
                .collect()
        })
        .unwrap_or_default();
    ClipSyllableAnalysisPayload {
        ok: true,
        clip_id: clip.id.clone(),
        take_id: take_id.to_string(),
        source_notes: analysis
            .map(|a| a.source_spans_sec.iter().map(|s| s.midi_note).collect())
            .unwrap_or_default(),
        analyzed_window_sec: analysis.map_or(window, |a| a.analyzed_window_sec),
        source_spans_sec: spans,
        algorithm: analysis
            .map(|a| a.algorithm.clone())
            .unwrap_or_else(|| SYLLABLE_ALGORITHM.to_string()),
        algorithm_version: analysis
            .map(|a| a.algorithm_version)
            .unwrap_or(SYLLABLE_ALGORITHM_VERSION),
        analyzed: analysis.is_some(),
        root_track_id: None,
        block_layout: None,
    }
}

/// Actually starts the background syllable analysis (called by the explicit "blocks visible +
/// Compose on" request).
pub(super) fn start_clip_syllables(state: &AppState, clip_id: String) {
    let Some(app) = state.app_handle.get().cloned() else {
        return;
    };
    tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        match analyze_clip_syllables_inner(state.clone(), clip_id) {
            Ok(reply) => {
                state.mark_project_dirty_and_retitle();
                emit_syllable_result(&state, &reply, true);
            }
            Err(error) => log::warn!("background syllable analysis failed: {error}"),
        }
    });
}

/// Syllable analysis lands in the project file, so it must prompt for saving, but it is not a
/// user edit and stays off the undo stack. Commit emits a single view update; batch analysis
/// emits once after the whole batch, done by the caller.
fn emit_syllable_result(state: &AppState, reply: &ClipSyllableAnalysisPayload, publish_view: bool) {
    let source_path = state.timeline.lock().ok().and_then(|timeline| {
        timeline
            .clips
            .iter()
            .find(|clip| clip.id == reply.clip_id)
            .and_then(|clip| clip.source_path().clone())
    });
    if let Some(app) = state.app_handle.get() {
        if let Ok(mut event) = serde_json::to_value(reply) {
            event["sourcePath"] = serde_json::json!(source_path);
            let _ = app.emit("clip_syllables_updated", event);
            if publish_view {
                if let (Some(root), Some(layout)) = (&reply.root_track_id, &reply.block_layout) {
                    let _ = app.emit(
                        "param_block_view_updated",
                        serde_json::json!({"rootTrackId":root,"view":layout}),
                    );
                }
            }
        }
    }
}

/// Read-only query: does not recompute when no stored analysis exists.
pub(super) fn get_clip_syllable_spans(
    state: State<'_, AppState>,
    clip_id: String,
) -> Result<ClipSyllableAnalysisPayload, String> {
    let tl = state.timeline.lock_or_recover().clone();
    let clip = tl
        .clips
        .iter()
        .find(|c| c.id == clip_id)
        .ok_or_else(|| "clip_not_found".to_string())?;
    let take = clip.active_take();
    let fp = tl.frame_period_ms();
    let digest = source_digest(clip, fp);
    let window = hifishifter_kernel::param_blocks::projection::clip_audible_source_window(clip);
    let analysis = take
        .syllable_analysis
        .as_ref()
        .filter(|a| a.is_current_for_window(&digest, window));
    Ok(payload(clip, &take.id, analysis, [window.0, window.1]))
}

/// Explicit re-analysis: uses the existing level / pitch caches; without F0 it relies on the
/// level estimate alone.
pub(super) fn analyze_clip_syllables(
    state: State<'_, AppState>,
    clip_id: String,
) -> Result<ClipSyllableAnalysisPayload, String> {
    let reply = analyze_clip_syllables_inner(state.clone(), clip_id)?;
    state.mark_project_dirty_and_retitle();
    emit_syllable_result(&state, &reply, true);
    Ok(reply)
}

/// Analyse a batch of clips with one command. The inner function already
/// writes the block view per clip; the batch emits one view update per root
/// after the whole batch, instead of one per clip.
pub(super) fn analyze_clip_syllables_batch(
    state: State<'_, AppState>,
    clip_ids: Vec<String>,
) -> Result<Vec<serde_json::Value>, String> {
    let mut results = Vec::with_capacity(clip_ids.len());
    let mut views: Vec<(String, hifishifter_kernel::param_blocks::ParamBlockView)> = Vec::new();
    for clip_id in clip_ids {
        match analyze_clip_syllables_inner(state.clone(), clip_id.clone()) {
            Ok(reply) => {
                if let (Some(root), Some(layout)) = (&reply.root_track_id, &reply.block_layout) {
                    if !views.iter().any(|(known, _)| known == root) {
                        views.push((root.clone(), layout.clone()));
                    }
                }
                emit_syllable_result(&state, &reply, false);
                results.push(serde_json::to_value(&reply).map_err(|error| error.to_string())?);
            }
            Err(error) => {
                log::warn!("batch syllable analysis failed for one clip: {error}");
                results.push(serde_json::json!({
                    "clipId": clip_id,
                    "analyzed": false,
                    "error": error,
                }));
            }
        }
    }
    state.mark_project_dirty_and_retitle();
    if let Some(app) = state.app_handle.get() {
        for (root, layout) in views {
            let _ = app.emit(
                "param_block_view_updated",
                serde_json::json!({"rootTrackId":root,"view":layout}),
            );
        }
    }
    Ok(results)
}

fn analyze_clip_syllables_inner(
    state: State<'_, AppState>,
    clip_id: String,
) -> Result<ClipSyllableAnalysisPayload, String> {
    let (tl_snapshot, clip) = {
        let guard = state.timeline.lock_or_recover();
        let clip = guard
            .clips
            .iter()
            .find(|c| c.id == clip_id)
            .cloned()
            .ok_or_else(|| "clip_not_found".to_string())?;
        (guard.clone(), clip)
    };
    let tl = tl_snapshot;
    let take = clip.active_take().clone();
    let window = hifishifter_kernel::param_blocks::projection::clip_audible_source_window(&clip);
    let fp = tl.frame_period_ms().max(0.1);
    let digest = source_digest(&clip, fp);

    // MIDI content already has exact note boundaries; do not overwrite them with audio estimates.
    if take.midi_note_data.as_ref().is_some_and(|n| !n.is_empty()) || clip.source_path().is_none() {
        set_syllable_analysis_progress(None);
        let window =
            hifishifter_kernel::param_blocks::projection::clip_audible_source_window(&clip);
        return Ok(payload(
            &clip,
            &take.id,
            take.syllable_analysis.as_ref(),
            [window.0, window.1],
        ));
    }
    /*
     * Idempotent: timeline refreshes may start analysis on the same Clip repeatedly. With a
     * current cache, return directly: no GAME reload, and `active` progress is not reset to 2%.
     */
    if let Some(analysis) = take
        .syllable_analysis
        .as_ref()
        .filter(|a| a.is_current_for_window(&digest, window))
    {
        if !analysis.source_spans_sec.is_empty() {
            set_syllable_analysis_progress(None);
            return Ok(payload(
                &clip,
                &take.id,
                Some(analysis),
                [window.0, window.1],
            ));
        }
    }

    set_syllable_analysis_progress(Some(SyllableAnalysisProgress {
        active: true,
        clip_id: clip.id.clone(),
        clip_name: clip.name.clone(),
        progress: 0.02,
        stage: "decoding".into(),
        algorithm: hifishifter_kernel::game_onnx::GAME_ALGORITHM.into(),
        message: None,
        completed_clips: None,
        total_clips: None,
    }));
    /*
     * Analyze only this Clip's window: GAME is a 100 fps attention map, cost ~ O(T^2). Running
     * the whole source and filtering to the window made a 0.23 s Clip wait 332 s; windowing makes
     * the cost proportional to the requested window.
     */
    let windows = [(window.0.min(window.1), window.0.max(window.1))];
    let game = hifishifter_kernel::game_onnx::resolve_model_dir().map(|dir| {
        hifishifter_kernel::game_onnx::analyze_source_windows(
            std::path::Path::new(clip.source_path().as_deref().unwrap_or("")),
            &dir,
            &windows,
            hifishifter_kernel::game_onnx::GAME_WINDOW_PAD_SEC,
            hifishifter_kernel::game_onnx::GameInferenceConfig::default(),
            &hifishifter_kernel::pitch_analysis::syllable_analysis_cancelled,
            &|done, total| {
                let fraction = 0.02 + 0.9 * (done as f32 / total.max(1) as f32);
                set_syllable_analysis_progress(Some(SyllableAnalysisProgress {
                    active: true,
                    clip_id: clip.id.clone(),
                    clip_name: clip.name.clone(),
                    progress: fraction.min(0.94),
                    stage: "diffusion".into(),
                    algorithm: hifishifter_kernel::game_onnx::GAME_ALGORITHM.into(),
                    message: Some(format!("{done}/{total} window(s)")),
                    completed_clips: None,
                    total_clips: None,
                }));
            },
        )
        .map(|mut per_window| per_window.remove(0))
    });
    let (spans, algorithm, version) = match game {
        Some(Ok(events)) => {
            set_syllable_analysis_progress(Some(SyllableAnalysisProgress {
                active: true,
                clip_id: clip.id.clone(),
                clip_name: clip.name.clone(),
                progress: 0.94,
                stage: "projecting".into(),
                algorithm: hifishifter_kernel::game_onnx::GAME_ALGORITHM.into(),
                message: None,
                completed_clips: None,
                total_clips: None,
            }));
            (
                hifishifter_kernel::game_onnx::full_source_voiced_spans(&events)
                    .into_iter()
                    .filter(|(start, end, _)| {
                        *end > window.0.min(window.1) && *start < window.0.max(window.1)
                    })
                    .map(|(start, end, note)| (start, end, Some(note)))
                    .collect(),
                hifishifter_kernel::game_onnx::GAME_ALGORITHM.to_string(),
                hifishifter_kernel::game_onnx::GAME_ALGORITHM_VERSION,
            )
        }
        Some(Err(error)) => {
            log::warn!("GAME syllable analysis failed, falling back to VAD: {error}");
            fallback_vad_spans(&clip, fp)
        }
        None => fallback_vad_spans(&clip, fp),
    };
    let analysis = if spans.is_empty() {
        None
    } else {
        Some(TakeSyllableAnalysis {
            algorithm,
            algorithm_version: version,
            source_digest: digest.clone(),
            source_spans_sec: hifishifter_kernel::pitch_analysis::normalize_source_spans(
                spans
                    .into_iter()
                    .map(
                        |(start, end, note)| hifishifter_kernel::pitch_analysis::SyllableSpan {
                            start_sec: start,
                            end_sec: end,
                            midi_note: note,
                            event_id: None,
                        },
                    )
                    .collect(),
            ),
            analyzed_window_sec: [window.0.min(window.1), window.0.max(window.1)],
        })
    };
    let result = {
        let mut guard = state.timeline.lock_or_recover();
        commit_analysis_metadata(
            &mut guard, &clip.id, &take.id, &digest, fp, window, analysis,
        )
    };
    set_syllable_analysis_progress(None);
    let reply = result?;
    // Syllable analysis lands in the project file (prompt to save) but is not a user edit: no
    // undo entry.
    // Inference only owns one Take's metadata. Do not replace its frozen
    // timeline snapshot or invalidate the entire project's audio generation.
    Ok(reply)
}

fn commit_analysis_metadata(
    timeline: &mut crate::state::TimelineState,
    clip_id: &str,
    take_id: &str,
    digest: &str,
    frame_period_ms: f64,
    window: (f64, f64),
    analysis: Option<TakeSyllableAnalysis>,
) -> Result<ClipSyllableAnalysisPayload, String> {
    let clip = timeline
        .clips
        .iter_mut()
        .find(|clip| clip.id == clip_id)
        .ok_or("stale syllable analysis result: clip removed")?;
    if clip.active_take().id != take_id || source_digest(clip, frame_period_ms) != digest {
        return Err("stale syllable analysis result: source or active take changed".into());
    }
    let take = clip
        .takes
        .iter_mut()
        .find(|take| take.id == take_id)
        .ok_or("stale syllable analysis result: take removed")?;
    // An empty detector result must not wipe a previously completed cache.
    if let Some(analysis) = analysis {
        // The baseline is a source-domain snapshot: widening the analyzed
        // window appends only the newly discovered spans, preserving user
        // "restore GAME segmentation" results across reanalysis.
        if analysis.algorithm == hifishifter_kernel::game_onnx::GAME_ALGORITHM {
            merge_game_baseline(
                &mut take.game_block_baseline,
                &analysis.algorithm,
                analysis.algorithm_version,
                [window.0.min(window.1), window.0.max(window.1)],
                &analysis.source_spans_sec,
            );
        }
        take.syllable_analysis = Some(analysis);
    }
    let projected_clip = clip.clone();
    let reply_window =
        hifishifter_kernel::param_blocks::projection::clip_audible_source_window(clip);
    let mut reply = payload(
        clip,
        take_id,
        clip.active_take().syllable_analysis.as_ref(),
        [reply_window.0, reply_window.1],
    );
    if let Some(root) = timeline.resolve_root_track_id(&projected_clip.track_id) {
        let edits = timeline
            .params_by_root_track
            .get(&root)
            .map(|params| params.param_block_edits.clone())
            .unwrap_or_default();
        let view = hifishifter_kernel::param_blocks::compose_param_block_view(
            timeline,
            &root,
            &edits,
            frame_period_ms,
        )?;
        timeline.ensure_params_for_root(&root);
        timeline
            .params_by_root_track
            .get_mut(&root)
            .unwrap()
            .param_block_view = Some(view.clone());
        reply.root_track_id = Some(root);
        reply.block_layout = Some(view);
    }
    Ok(reply)
}

fn fallback_vad_spans(
    clip: &crate::state::Clip,
    fp: f64,
) -> (Vec<(f64, f64, Option<f32>)>, String, u32) {
    set_syllable_analysis_progress(Some(SyllableAnalysisProgress {
        active: true,
        clip_id: clip.id.clone(),
        clip_name: clip.name.clone(),
        progress: 0.55,
        stage: "vad_fallback".into(),
        algorithm: SYLLABLE_ALGORITHM.into(),
        message: Some("GAME model unavailable; using VAD fallback".into()),
        completed_clips: None,
        total_clips: None,
    }));
    let (level, pitch) =
        hifishifter_kernel::pitch_analysis::clip_analysis::analyze_clip_for_syllables(clip, fp)
            .unwrap_or_default();
    let window = hifishifter_kernel::param_blocks::projection::clip_audible_source_window(clip);
    let spans = if level.is_empty() {
        Vec::new()
    } else {
        estimate_syllable_spans(&level, &pitch, fp, SyllableConfig::default())
            .into_iter()
            .filter(|span| {
                span.end_sec > window.0.min(window.1) && span.start_sec < window.0.max(window.1)
            })
            .collect()
    };
    (
        spans
            .into_iter()
            .map(|span| (span.start_sec, span.end_sec, span.midi_note))
            .collect(),
        SYLLABLE_ALGORITHM.to_string(),
        SYLLABLE_ALGORITHM_VERSION,
    )
}

#[cfg(test)]
mod tests;
