//! Syllable analysis of several clips in one command.
//!
//! Design notes: docs/backend/src-tauri/commands/syllable.md
use super::*;
use hifishifter_kernel::game_onnx::{
    analyze_source_windows, full_source_voiced_spans, merged_window_count, resolve_model_dir,
    GameInferenceConfig, GAME_ALGORITHM, GAME_ALGORITHM_VERSION, GAME_WINDOW_PAD_SEC,
};
use hifishifter_kernel::param_blocks::{projection::clip_audible_source_window, ParamBlockView};
use hifishifter_kernel::pitch_analysis::syllable_analysis_cancelled;

/// A clip to analyse, from a timeline snapshot. The commit checks its identity again.
struct BatchSyllableCandidate {
    index: usize,
    clip: crate::state::Clip,
    take_id: String,
    window: (f64, f64),
    digest: String,
}

fn batch_windows(candidates: &[BatchSyllableCandidate], members: &[usize]) -> Vec<(f64, f64)> {
    members
        .iter()
        .map(|index| {
            let window = candidates[*index].window;
            (window.0.min(window.1), window.0.max(window.1))
        })
        .collect()
}

fn record_batch_reply(
    state: &State<'_, AppState>,
    index: usize,
    reply: &ClipSyllableAnalysisPayload,
    views: &mut Vec<(String, ParamBlockView)>,
    results: &mut [Option<serde_json::Value>],
) -> Result<(), String> {
    if let (Some(root), Some(layout)) = (&reply.root_track_id, &reply.block_layout) {
        if !views.iter().any(|(known, _)| known == root) {
            views.push((root.clone(), layout.clone()));
        }
    }
    emit_syllable_result(state, reply, false);
    results[index] = Some(serde_json::to_value(reply).map_err(|error| error.to_string())?);
    Ok(())
}

fn commit_batch_candidate(
    state: &State<'_, AppState>,
    candidate: &BatchSyllableCandidate,
    frame_period_ms: f64,
    analysis: Option<TakeSyllableAnalysis>,
    views: &mut Vec<(String, ParamBlockView)>,
    results: &mut [Option<serde_json::Value>],
) -> Result<(), String> {
    let result = {
        let mut guard = state.timeline.lock_or_recover();
        commit_analysis_metadata(
            &mut guard,
            &candidate.clip.id,
            &candidate.take_id,
            &candidate.digest,
            frame_period_ms,
            candidate.window,
            analysis,
        )
    };
    match result {
        Ok(reply) => record_batch_reply(state, candidate.index, &reply, views, results),
        Err(error) => {
            log::warn!("batch syllable analysis failed for one clip: {error}");
            results[candidate.index] = Some(serde_json::json!({
                "clipId": candidate.clip.id,
                "analyzed": false,
                "error": error,
            }));
            Ok(())
        }
    }
}

fn commit_vad(
    state: &State<'_, AppState>,
    candidate: &BatchSyllableCandidate,
    frame_period_ms: f64,
    views: &mut Vec<(String, ParamBlockView)>,
    results: &mut [Option<serde_json::Value>],
) -> Result<(), String> {
    let (spans, algorithm, version) = fallback_vad_spans(&candidate.clip, frame_period_ms);
    let analysis = make_take_analysis(
        spans,
        algorithm,
        version,
        &candidate.digest,
        candidate.window,
    );
    commit_batch_candidate(state, candidate, frame_period_ms, analysis, views, results)
}

/// Analyses a batch of clips. Clips are grouped by source file, so each source is decoded once
/// and its overlapping windows share inferences. Every clip still commits on its own; each root's
/// block view is sent once, after the whole batch.
pub(in crate::commands) fn analyze_clip_syllables_batch(
    state: State<'_, AppState>,
    clip_ids: Vec<String>,
) -> Result<Vec<serde_json::Value>, String> {
    // Once per batch: a cancel that arrives later must stop the remaining clips too.
    begin_syllable_analysis_request();

    let snapshot = {
        let guard = state.timeline.lock_or_recover();
        guard.clone()
    };
    let fp = snapshot.frame_period_ms().max(0.1);

    let mut results: Vec<Option<serde_json::Value>> = vec![None; clip_ids.len()];
    let mut views: Vec<(String, ParamBlockView)> = Vec::new();
    let mut candidates: Vec<BatchSyllableCandidate> = Vec::new();

    for (index, clip_id) in clip_ids.iter().enumerate() {
        let Some(clip) = snapshot
            .clips
            .iter()
            .find(|clip| clip.id == *clip_id)
            .cloned()
        else {
            results[index] = Some(serde_json::json!({
                "clipId": clip_id,
                "analyzed": false,
                "error": "clip_not_found",
            }));
            continue;
        };
        let take = clip.active_take().clone();
        let window = clip_audible_source_window(&clip);
        let digest = source_digest(&clip, fp);

        // MIDI content has exact note boundaries, and a current analysis is reused.
        let skip = take.midi_note_data.as_ref().is_some_and(|n| !n.is_empty())
            || clip.source_path().is_none()
            || take.syllable_analysis.as_ref().is_some_and(|analysis| {
                analysis.is_current_for_window(&digest, window)
                    && !analysis.source_spans_sec.is_empty()
            });
        if skip {
            let reply = payload(
                &clip,
                &take.id,
                take.syllable_analysis.as_ref(),
                [window.0, window.1],
            );
            record_batch_reply(&state, index, &reply, &mut views, &mut results)?;
            continue;
        }
        candidates.push(BatchSyllableCandidate {
            index,
            clip,
            take_id: take.id,
            window,
            digest,
        });
    }

    if !candidates.is_empty() {
        let mut groups: std::collections::BTreeMap<String, Vec<usize>> =
            std::collections::BTreeMap::new();
        for (candidate_index, candidate) in candidates.iter().enumerate() {
            groups
                .entry(candidate.clip.source_path().clone().unwrap_or_default())
                .or_default()
                .push(candidate_index);
        }
        let model_dir = resolve_model_dir();
        let total_windows: usize = groups
            .values()
            .map(|members| {
                merged_window_count(&batch_windows(&candidates, members), GAME_WINDOW_PAD_SEC)
            })
            .sum::<usize>()
            .max(1);
        let mut completed_windows = 0usize;

        'groups: for (source_path, members) in &groups {
            let windows = batch_windows(&candidates, members);
            let first = &candidates[members[0]];
            let group_windows = merged_window_count(&windows, GAME_WINDOW_PAD_SEC);
            let game = match model_dir.as_deref() {
                Some(dir) => analyze_source_windows(
                    std::path::Path::new(source_path),
                    dir,
                    &windows,
                    GAME_WINDOW_PAD_SEC,
                    GameInferenceConfig::default(),
                    &syllable_analysis_cancelled,
                    &|done, _total| {
                        let fraction =
                            (completed_windows + done) as f32 / total_windows.max(1) as f32;
                        set_syllable_analysis_progress(Some(SyllableAnalysisProgress {
                            active: true,
                            clip_id: first.clip.id.clone(),
                            clip_name: first.clip.name.clone(),
                            progress: (0.02 + 0.9 * fraction).min(0.94),
                            stage: "diffusion".into(),
                            algorithm: GAME_ALGORITHM.into(),
                            message: Some(format!(
                                "{}/{} window(s)",
                                completed_windows + done,
                                total_windows
                            )),
                            completed_clips: None,
                            total_clips: None,
                        }));
                    },
                )
                .map(Some),
                None => Ok(None),
            };
            match game {
                Ok(Some(per_window)) => {
                    for (offset, member) in members.iter().enumerate() {
                        let candidate = &candidates[*member];
                        let events = per_window.get(offset).map(Vec::as_slice).unwrap_or(&[]);
                        let spans = full_source_voiced_spans(events)
                            .into_iter()
                            .filter(|(start, end, _)| {
                                *end > candidate.window.0.min(candidate.window.1)
                                    && *start < candidate.window.0.max(candidate.window.1)
                            })
                            .map(|(start, end, note)| (start, end, Some(note)))
                            .collect();
                        let analysis = make_take_analysis(
                            spans,
                            GAME_ALGORITHM.to_string(),
                            GAME_ALGORITHM_VERSION,
                            &candidate.digest,
                            candidate.window,
                        );
                        commit_batch_candidate(
                            &state,
                            candidate,
                            fp,
                            analysis,
                            &mut views,
                            &mut results,
                        )?;
                    }
                }
                Ok(None) => {
                    for member in members {
                        let candidate = &candidates[*member];
                        commit_vad(&state, candidate, fp, &mut views, &mut results)?;
                    }
                }
                Err(error) => {
                    // A cancel is not a reason to fall back: storing VAD results would make it
                    // look like a finished analysis. The rest is reported as cancelled below.
                    if syllable_analysis_cancelled() {
                        log::info!("batch syllable analysis cancelled");
                        break 'groups;
                    }
                    log::warn!("GAME syllable analysis failed, falling back to VAD: {error}");
                    for member in members {
                        let candidate = &candidates[*member];
                        commit_vad(&state, candidate, fp, &mut views, &mut results)?;
                    }
                }
            }
            completed_windows += group_windows;
        }
        // Clips left over by a cancel are failures with an error, so the frontend may retry them.
        for candidate in &candidates {
            if results[candidate.index].is_none() {
                results[candidate.index] = Some(serde_json::json!({
                    "clipId": candidate.clip.id,
                    "analyzed": false,
                    "error": "analysis_cancelled",
                }));
            }
        }
    }

    set_syllable_analysis_progress(None);
    state.mark_project_dirty_and_retitle();
    if let Some(app) = state.app_handle.get() {
        for (root, layout) in views {
            let _ = app.emit(
                "param_block_view_updated",
                serde_json::json!({"rootTrackId":root,"view":layout}),
            );
        }
    }
    Ok(results
        .into_iter()
        .map(|result| {
            result.unwrap_or_else(|| {
                serde_json::json!({"clipId": "", "analyzed": false, "error": "analysis_missing"})
            })
        })
        .collect())
}
