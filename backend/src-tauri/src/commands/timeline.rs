use crate::state::{
    AppState, SplitTransitionDurationUnit, SplitTransitionMode, SplitTransitionOptions,
};
use base64::Engine;
use hifishifter_kernel::{
    audio_utils, channel_policy, clip_rendering_state, config,
    editor::{pitch_reference, ConfiguredClipCommands},
    formant_cache, media, models, pitch_analysis, stereo_detect, synth_clip_cache,
};
use hifishifter_kernel::{error_code::ErrorCode, sync::MutexExt};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use tauri::Emitter;
use tauri::Manager;
use tauri::State;
use uuid::Uuid;

use super::common::ensure_temp_dir;

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ClipFormantStatusPayload {
    clip_id: String,
    status: String,
}

fn emit_clip_formant_status(app: &tauri::AppHandle, clip_id: &str, status: &str) {
    let _ = app.emit(
        "clip_formant_status",
        ClipFormantStatusPayload {
            clip_id: clip_id.to_string(),
            status: status.to_string(),
        },
    );
}

fn clip_formant_rebuild_needs_refresh(
    before: Option<&crate::state::Clip>,
    after: &crate::state::Clip,
) -> bool {
    let before_enabled = before
        .and_then(|clip| clip.formant_morph.as_ref())
        .map(|params| params.enabled)
        .unwrap_or(false);
    let after_enabled = after
        .formant_morph
        .as_ref()
        .map(|params| params.enabled)
        .unwrap_or(false);

    if !before_enabled && !after_enabled {
        return false;
    }

    let before_params = before.and_then(|clip| clip.formant_morph.as_ref());
    let after_params = after.formant_morph.as_ref();
    let params_changed = before_params != after_params;
    let source_changed = before
        .map(|clip| {
            clip.source_path() != after.source_path()
                || (clip.source_start_sec() - after.source_start_sec()).abs() > 1e-9
                || (clip.source_end_sec() - after.source_end_sec()).abs() > 1e-9
                || clip.reversed() != after.reversed()
        })
        .unwrap_or(after_enabled);

    params_changed || source_changed
}

fn schedule_clip_formant_rebuild(state: &AppState, clip: crate::state::Clip) {
    let Some(app) = state.app_handle.get().cloned() else {
        return;
    };
    let clip_id = clip.id.clone();
    let Some(formant) = clip.formant_morph.as_ref() else {
        formant_cache::cancel_formant_rebuild_generation(&clip_id);
        return;
    };
    if !formant.enabled {
        formant_cache::cancel_formant_rebuild_generation(&clip_id);
        return;
    }

    let generation = formant_cache::begin_formant_rebuild_generation(&clip_id);
    if let Some(formant) = clip.formant_morph.as_ref() {
        formant_cache::formant_debug_log(format!(
            "schedule rebuild clip_id={} generation={} f1={:.1} f2={:.1} strength={:.3} source={} range=[{:.3},{:.3}] reversed={}",
            clip_id,
            generation,
            formant.target_f1_hz,
            formant.target_f2_hz,
            formant.strength,
            clip.source_path().as_deref().unwrap_or(""),
            clip.source_start_sec(),
            clip.source_end_sec(),
            clip.reversed(),
        ));
    }
    emit_clip_formant_status(&app, &clip_id, "rebuilding");

    let out_rate = state.audio_engine.sample_rate_hz().max(8_000);
    std::thread::spawn(move || {
        let result = formant_cache::compute_formant_cache_entry_for_clip(&clip, out_rate);

        if !formant_cache::is_current_formant_rebuild_generation(&clip_id, generation) {
            formant_cache::formant_debug_log(format!(
                "discard stale rebuild clip_id={} generation={}",
                clip_id, generation
            ));
            return;
        }

        match result {
            Ok((key, entry)) => {
                formant_cache::formant_debug_log(format!(
                    "rebuild ready clip_id={} generation={} frames={} sr={}",
                    clip_id, generation, entry.frames, entry.sample_rate
                ));
                formant_cache::insert_formant_cache_entry(key, entry);
                emit_clip_formant_status(&app, &clip_id, "ready");
                let state = app.state::<AppState>();
                let timeline = match state.timeline.lock() {
                    Ok(guard) => guard.clone(),
                    Err(poisoned) => poisoned.into_inner().clone(),
                };
                state.audio_engine.update_timeline(timeline);
            }
            Err(error) => {
                formant_cache::formant_debug_log(format!(
                    "rebuild failed clip_id={} generation={} error={}",
                    clip_id, generation, error
                ));
                emit_clip_formant_status(&app, &clip_id, "failed");
            }
        }
    });
}

// ===================== dialogs / io =====================

/// Builds an import failure response: ok=false with the reason in missing_files (existing
/// convention).
fn import_audio_bytes_error(message: &str) -> models::TimelineStatePayload {
    let mut payload =
        crate::state::unversioned_timeline_payload(&crate::state::TimelineState::default());
    payload.ok = false;
    payload.missing_files = Some(vec![message.to_string()]);
    payload
}

/// Byte cap (1 GiB) of `import_audio_bytes` after decoding.
/// `MAX_IMPORT_AUDIO_BASE64_LEN` is the matching base64 text length cap (see import_audio_bytes).
const MAX_IMPORT_AUDIO_BYTES: usize = 1024 * 1024 * 1024;
const MAX_IMPORT_AUDIO_BASE64_LEN: usize = MAX_IMPORT_AUDIO_BYTES / 3 * 4 + 4;

/// Where imported media lands: the project media directory when the project is saved
/// (`<project dir>/<name>_media/`), else the unsaved session directory
/// (`<local root>/unsaved/<session>/`); see `hifishifter_kernel::media_paths`. Never a temp dir
/// or the settings dir; rationale: docs/backend/src-tauri/commands/timeline.md.
fn import_target_dir(state: &AppState) -> Option<std::path::PathBuf> {
    let project_path = state.current_project_path();
    let local_root = hifishifter_kernel::app_paths::local_data_dir();
    let session = state.import_session_id().to_string();
    let dir = hifishifter_kernel::media_paths::import_target_dir(
        project_path.as_deref(),
        local_root.as_deref(),
        &session,
    )?;
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

/// Extensions that must NOT be written by a drag-drop import: on the three platforms they run
/// on double-click (or can edit the registry / load a DLL).
const FORBIDDEN_IMPORT_EXTS: &[&str] = &[
    "exe", "com", "scr", "pif", "bat", "cmd", "ps1", "psm1", "vbs", "vbe", "js", "jse", "wsf",
    "wsh", "msi", "msp", "lnk", "url", "reg", "hta", "cpl", "dll", "ocx", "sys", "jar", "sh",
    "command", "desktop", "app",
];

/// Extension used for drag-drop import files (alphanumeric only, at most 8 chars). Dangerous
/// extensions are downgraded to `bin` (decoding probes the content, not the extension); why this
/// must be locked down: docs/backend/src-tauri/commands/timeline.md.
fn import_file_extension(file_name: &str) -> String {
    let raw = Path::new(file_name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let cleaned: String = raw
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(8)
        .collect();
    if cleaned.is_empty() || FORBIDDEN_IMPORT_EXTS.contains(&cleaned.as_str()) {
        return "bin".to_string();
    }
    cleaned
}
pub(super) fn import_audio_bytes(
    state: State<'_, AppState>,
    file_name: String,
    base64_data: String,
    track_id: Option<Option<String>>,
    start_sec: Option<f64>,
) -> models::TimelineStatePayload {
    if hifishifter_kernel::log_policy::probes_enabled() {
        log::warn!(
            "import_audio_bytes(file_name={}, base64_len={}, track_id={:?}, start_sec={:?})",
            file_name,
            base64_data.len(),
            track_id,
            start_sec
        );
    }
    // Check the length first, before allocating (same reason as `MAX_ASSET_BASE64_LEN` in the
    // notebook module: base64 decoding allocates 3/4 of the input at once). Legit drops reach
    // hundreds of MB; beyond 1 GiB decoded it is an abnormal payload and must not drive this
    // process's allocation.
    if base64_data.len() > MAX_IMPORT_AUDIO_BASE64_LEN {
        return import_audio_bytes_error("import_audio_too_large");
    }
    let engine = base64::engine::general_purpose::STANDARD;
    // Decode/write failures must return an explicit error: silent degradation would give the user
    // a zero-length clip pointing at a missing temp file with nothing to diagnose.
    let bytes = match engine.decode(base64_data.as_bytes()) {
        Ok(b) if !b.is_empty() => b,
        Ok(_) => {
            return import_audio_bytes_error("decoded audio payload is empty");
        }
        Err(e) => {
            return import_audio_bytes_error(&format!("base64 decode failed: {e}"));
        }
    };

    let ext = import_file_extension(&file_name);
    // Target: see `import_target_dir`. This file is the clip's only copy, so never put it in a
    // temp dir cleared at startup; fall back to the temp dir only when neither the project path
    // nor the local data root can be resolved.
    let path = match import_target_dir(&state) {
        Some(dir) => dir.join(format!("import_{}.{}", Uuid::new_v4().simple(), ext)),
        None => ensure_temp_dir()
            .ok()
            .unwrap_or_else(std::env::temp_dir)
            .join(format!("import_{}.{}", Uuid::new_v4().simple(), ext)),
    };

    if let Err(e) = fs::write(&path, &bytes) {
        // The message must name the ACTUAL target, and mention the project media dir because that
        // location usually lacks write permission (project on a read-only share).
        return import_audio_bytes_error(&format!(
            "failed to write imported file to {}: {e} (imported media is stored next to the project, in the <project name>_media folder)",
            path.display()
        ));
    }

    // Same decodability check as import_audio_item: an undecodable payload would leave a bad
    // clip (duration falls back to 4 s, no waveform) whose temp file is never cleaned up.
    let Some(header) = audio_utils::try_read_audio_header_only(&path) else {
        let _ = fs::remove_file(&path);
        return import_audio_bytes_error(&format!(
            "media_has_no_audio_or_unsupported_codec: {}",
            path.display()
        ));
    };
    // Import channel-policy decision: before taking the timeline lock (may decode audio).
    let channel_decision = channel_policy::precompute_decision(
        Some(&path),
        Some(header.channels),
        None,
        &config::channel_import_policy(),
    );

    let mut tl = state.timeline.lock_or_recover();
    state.checkpoint_timeline(&tl, crate::state::HistoryOp::ImportMedia);
    let resolved_track_id: Option<String> = match track_id {
        None => None,
        Some(Some(id)) => Some(id),
        Some(None) => Some(tl.add_track(Some("Track".to_string()), None, None)),
    };

    // The disk name is import_<uuid>.<ext> (no name clashes); the display name is the original
    // file name the user sees.
    let clip_id = tl.import_audio_item_configured(
        &path.display().to_string(),
        resolved_track_id,
        start_sec,
        channel_decision,
        Some(file_name.as_str()),
    );
    // Only root tracks with Compose on need GAME. Queue it at import; model inference runs on a
    // background thread so a 200 MB audio import is not held up by inference.
    let root_id = tl
        .clips
        .iter()
        .find(|clip| clip.id == clip_id)
        .and_then(|clip| tl.resolve_root_track_id(&clip.track_id));
    let schedule_syllables = if let Some(root_id) = root_id {
        if tl
            .tracks
            .iter()
            .any(|track| track.id == root_id && track.compose_enabled)
        {
            Some(clip_id)
        } else {
            None
        }
    } else {
        None
    };
    state.audio_engine.update_timeline(tl.clone());
    let mut payload = state.timeline_payload(&tl);
    payload.project = Some(state.project_meta_payload());
    drop(tl);
    if let Some(clip_id) = schedule_syllables {
        crate::commands::syllable::start_clip_syllables(&state, clip_id);
    }
    payload
}

pub(super) fn import_audio_item(
    state: State<'_, AppState>,
    audio_path: String,
    track_id: Option<Option<String>>,
    start_sec: Option<f64>,
    media_audio_stream_index: Option<usize>,
) -> models::TimelineStatePayload {
    if hifishifter_kernel::log_policy::probes_enabled() {
        log::warn!(
            "import_audio_item(audio_path={}, track_id={:?}, start_sec={:?}, stream={:?})",
            audio_path,
            track_id,
            start_sec,
            media_audio_stream_index
        );
    }

    // Multi-track video: when the user picks a track, extract it to a WAV cache next to the
    // source and import normally. Otherwise keep the original media path and let Symphonia decode
    // the default track on demand.
    let source_path = if let Some(stream_index) = media_audio_stream_index {
        if media::is_video_extension(std::path::Path::new(&audio_path)) {
            match media::extract_audio_stream_to_wav(
                std::path::Path::new(&audio_path),
                stream_index,
            ) {
                Ok(path) => path,
                Err(error) => {
                    let tl = state.timeline.lock_or_recover();
                    let mut payload = state.timeline_payload(&tl);
                    payload.project = Some(state.project_meta_payload());
                    payload.ok = false;
                    payload.created_clip_ids = Some(vec![]);
                    payload.missing_files = Some(vec![error]);
                    return payload;
                }
            }
        } else {
            audio_path.clone()
        }
    } else {
        audio_path.clone()
    };

    let source_meta = std::path::Path::new(&source_path);
    let header = if source_meta.exists() {
        audio_utils::try_read_audio_header_only(source_meta)
    } else {
        None
    };
    if source_meta.exists() && header.is_none() {
        let tl = state.timeline.lock_or_recover();
        let mut payload = state.timeline_payload(&tl);
        payload.project = Some(state.project_meta_payload());
        payload.ok = false;
        payload.created_clip_ids = Some(vec![]);
        payload.missing_files = Some(vec![format!(
            "media_has_no_audio_or_unsupported_codec: {}",
            source_meta.display()
        )]);
        return payload;
    }

    // Import channel-policy decision: before taking the timeline lock (may decode audio; that
    // lock is the serialization point of all commands and UI polling).
    let channel_decision = channel_policy::precompute_decision(
        Some(source_meta),
        header.as_ref().map(|h| h.channels),
        None,
        &config::channel_import_policy(),
    );

    {
        let mut rt = state.runtime.lock_or_recover();
        rt.audio_loaded = true;
    }

    let mut tl = state.timeline.lock_or_recover();
    state.checkpoint_timeline(&tl, crate::state::HistoryOp::ImportMedia);
    let resolved_track_id: Option<String> = match track_id {
        None => None,
        Some(Some(id)) => Some(id),
        Some(None) => Some(tl.add_track(Some("Track".to_string()), None, None)),
    };

    // Import by path: the display name is the disk file name, nothing extra to specify.
    let clip_id = tl.import_audio_item_configured(
        &source_path,
        resolved_track_id,
        start_sec,
        channel_decision,
        None,
    );
    let schedule_syllables = tl
        .clips
        .iter()
        .find(|clip| clip.id == clip_id)
        .and_then(|clip| tl.resolve_root_track_id(&clip.track_id))
        .filter(|root_id| {
            tl.tracks
                .iter()
                .any(|track| track.id == *root_id && track.compose_enabled)
        })
        .map(|_| clip_id);
    state.audio_engine.update_timeline(tl.clone());
    let mut payload = state.timeline_payload(&tl);
    payload.project = Some(state.project_meta_payload());
    drop(tl);
    if let Some(clip_id) = schedule_syllables {
        crate::commands::syllable::start_clip_syllables(&state, clip_id);
    }
    payload
}

// ===================== timeline CRUD =====================

pub(super) fn add_track(
    state: State<'_, AppState>,
    name: Option<String>,
    parent_track_id: Option<String>,
    index: Option<usize>,
) -> models::TimelineStatePayload {
    let mut tl = state.timeline.lock_or_recover();
    state.checkpoint_timeline(&tl, crate::state::HistoryOp::AddTrack);
    tl.add_track(name, parent_track_id, index);
    state.audio_engine.update_timeline(tl.clone());
    let mut payload = state.timeline_payload(&tl);
    payload.project = Some(state.project_meta_payload());
    payload
}

pub(super) fn remove_track(
    state: State<'_, AppState>,
    track_id: String,
) -> models::TimelineStatePayload {
    let mut tl = state.timeline.lock_or_recover();
    state.checkpoint_timeline(&tl, crate::state::HistoryOp::RemoveTrack);

    // Before deleting: BFS-collect the track ids to be removed and their clip ids, to clean the
    // global caches afterwards.
    let clip_ids_to_clean = {
        let mut to_remove = vec![track_id.clone()];
        let mut idx = 0;
        while idx < to_remove.len() {
            let cur = to_remove[idx].clone();
            for child in tl
                .tracks
                .iter()
                .filter(|t| t.parent_id.as_deref() == Some(cur.as_str()))
                .map(|t| t.id.clone())
            {
                to_remove.push(child);
            }
            idx += 1;
        }
        let remove_set: std::collections::HashSet<&str> =
            to_remove.iter().map(|s| s.as_str()).collect();
        tl.clips
            .iter()
            .filter(|c| remove_set.contains(c.track_id.as_str()))
            .map(|c| c.id.clone())
            .collect::<Vec<String>>()
    };

    tl.remove_track(&track_id);
    state.audio_engine.update_timeline(tl.clone());

    // Clean the global synthesis caches and render state of removed clips (no leaks / stale data).
    for clip_id in &clip_ids_to_clean {
        synth_clip_cache::invalidate_clip_all_caches(clip_id);
    }

    // Take the lock outside the loop to avoid O(N) lock contention
    if let Ok(mut mgr) = clip_rendering_state::global_clip_rendering_state().lock() {
        for clip_id in &clip_ids_to_clean {
            mgr.remove_state(clip_id);
        }
    }

    let mut payload = state.timeline_payload(&tl);
    payload.project = Some(state.project_meta_payload());
    payload
}

pub(super) fn duplicate_track(
    state: State<'_, AppState>,
    track_id: String,
    parent_track_id: Option<String>,
    target_index: Option<usize>,
) -> models::TimelineStatePayload {
    let mut tl = state.timeline.lock_or_recover();
    state.checkpoint_timeline(&tl, crate::state::HistoryOp::DuplicateTrack);
    // Whether targetIndex exists switches the "copy-drag" placement:
    // - Some(index): move the cloned subtree to that position. parentTrackId null (None after
    //   serde) means the root level, a perfectly valid target; it must never trigger the default
    //   fallback, or every root-level drop would degrade to "clone right next to the source".
    // - None: no position (context menu "clone track"): stay next to the source track.
    let new_track_ids = match target_index {
        Some(index) => tl.duplicate_track_to(&track_id, parent_track_id, index),
        None => tl.duplicate_track(&track_id),
    };
    state.audio_engine.update_timeline(tl.clone());
    let mut payload = state.timeline_payload(&tl);
    payload.created_track_ids = Some(new_track_ids);
    payload.project = Some(state.project_meta_payload());
    payload
}

pub(super) fn move_track(
    state: State<'_, AppState>,
    track_id: String,
    target_index: usize,
    parent_track_id: Option<String>,
) -> models::TimelineStatePayload {
    let mut tl = state.timeline.lock_or_recover();
    state.checkpoint_timeline(&tl, crate::state::HistoryOp::MoveTrack);
    tl.move_track(&track_id, target_index, parent_track_id);
    state.audio_engine.update_timeline(tl.clone());
    let mut payload = state.timeline_payload(&tl);
    payload.project = Some(state.project_meta_payload());
    payload
}

pub(super) fn set_track_state(
    state: State<'_, AppState>,
    track_id: String,
    muted: Option<bool>,
    solo: Option<bool>,
    volume: Option<f32>,
    compose_enabled: Option<bool>,
    pitch_analysis_algo: Option<String>,
    color: Option<String>,
    name: Option<String>,
    preview_gesture_id: Option<String>,
) -> models::TimelineStatePayload {
    let mut tl = state.timeline.lock_or_recover();
    state.checkpoint_timeline(&tl, crate::state::HistoryOp::EditTrack);
    let algo = pitch_analysis_algo
        .as_deref()
        .map(crate::state::PitchAnalysisAlgo::from_id);
    tl.set_track_state(
        &track_id,
        muted,
        solo,
        volume,
        compose_enabled,
        algo,
        color,
        name,
    );
    // An algorithm / Compose change rewrites the root curve assembly key (input of
    // build_root_pitch_key), but the engine's scheduling only covers "clip parameter changes":
    // with every per-clip cache hit no analysis-complete callback reassembles the root curve.
    // Schedule once after the lock is released: reassemble on the spot if not converged, else it
    // is a pure key comparison with no side effects.
    let root_id = tl.resolve_root_track_id(&track_id);
    state.audio_engine.update_timeline(tl.clone());
    if let Some(gesture_id) = preview_gesture_id {
        // Same mpsc queue as UpdateTimeline: ordering guarantees "swap the authoritative snapshot
        // first, then clear the preview frames".
        state.audio_engine.clear_gain_preview(gesture_id);
    }
    let mut payload = state.timeline_payload(&tl);
    payload.project = Some(state.project_meta_payload());
    drop(tl);
    if let Some(root_id) = root_id {
        pitch_analysis::maybe_schedule_pitch_orig(&state.timeline, &root_id);
    }
    payload
}

pub(super) fn select_track(
    state: State<'_, AppState>,
    track_id: String,
) -> models::TimelineStatePayload {
    let mut tl = state.timeline.lock_or_recover();
    tl.select_track(&track_id);
    state.audio_engine.update_timeline(tl.clone());
    let mut payload = state.timeline_payload(&tl);
    payload.project = Some(state.project_meta_payload());
    payload
}

pub(super) fn set_project_length(
    state: State<'_, AppState>,
    project_sec: f64,
) -> models::TimelineStatePayload {
    let mut tl = state.timeline.lock_or_recover();
    state.checkpoint_timeline(&tl, crate::state::HistoryOp::EditProjectLength);
    tl.set_project_length(project_sec);
    state.audio_engine.update_timeline(tl.clone());
    let mut payload = state.timeline_payload(&tl);
    payload.project = Some(state.project_meta_payload());
    payload
}

pub(super) fn add_clip(
    state: State<'_, AppState>,
    track_id: Option<String>,
    name: Option<String>,
    start_sec: Option<f64>,
    length_sec: Option<f64>,
    source_path: Option<String>,
) -> models::TimelineStatePayload {
    // Import channel-policy decision: before taking the timeline lock (smart mode decodes audio).
    // Without a source_path (blank Clip) the decision returns NoSource (no record written).
    let channel_decision = precompute_decision_for_source(source_path.as_deref());

    let mut tl = state.timeline.lock_or_recover();
    state.checkpoint_timeline(&tl, crate::state::HistoryOp::AddClip);
    let clip_id = tl.add_clip_configured(track_id, name, start_sec, length_sec, source_path);
    tl.apply_channel_decision_to_clip(&clip_id, channel_decision);
    state.audio_engine.update_timeline(tl.clone());
    let mut payload = state.timeline_payload(&tl);
    payload.project = Some(state.project_meta_payload());
    payload
}

/// Outside the lock: computes the channel landing for one source path to import. An empty path is
/// always `NOOP` (source-less Takes are outside the fold). Interactive basis
/// (`precompute_decision`): the container decode budget is
/// [`stereo_detect::IMPORT_CONTAINER_BUDGET_SEC`]; long media return "pending" and the following
/// background scan decides with the full budget.
fn precompute_decision_for_source(source_path: Option<&str>) -> channel_policy::ChannelResolution {
    let Some(path) = source_path.map(str::trim).filter(|p| !p.is_empty()) else {
        return channel_policy::ChannelResolution::NOOP;
    };
    let policy = config::channel_import_policy();
    channel_policy::precompute_decision(Some(Path::new(path)), None, None, &policy)
}

pub(super) fn create_clips_bulk(
    state: State<'_, AppState>,
    payload: crate::state::CreateClipsBulkPayload,
) -> models::TimelineStatePayload {
    // Outside the lock: pre-decide the channel policy of templates created from scratch by
    // source_path, GROUPED by path (templates sharing a source would otherwise multiply the decode
    // volume while the user waits). Templates with `source_clip_id` are copies: they clone the
    // source Clip's Take (incl. a user-set channel_mode), which must be kept, not rewritten.
    let policy = config::channel_import_policy();
    let requests: Vec<channel_policy::ScanRequest<'_>> = payload
        .templates
        .iter()
        .map(|template| {
            let path = if template.source_clip_id.is_some() {
                // Copy semantics: excluded from the decision (placeholder request, skipped below
                // with a `None` landing).
                None
            } else {
                template.source_path.as_deref()
            };
            channel_policy::ScanRequest {
                source_path: path.map(str::trim).filter(|p| !p.is_empty()).map(Path::new),
                source_channels: None,
                region: None,
            }
        })
        .collect();
    let grouped = channel_policy::precompute_decisions_grouped(&requests, &policy);
    let decisions: Vec<Option<channel_policy::ChannelResolution>> = payload
        .templates
        .iter()
        .zip(grouped)
        .map(|(template, resolution)| {
            if template.source_clip_id.is_some() {
                None
            } else {
                Some(resolution)
            }
        })
        .collect();

    let mut tl = state.timeline.lock_or_recover();
    state.checkpoint_timeline(&tl, crate::state::HistoryOp::AddClip);
    let created_clip_ids = tl.create_clips_bulk_configured(&payload);
    for (clip_id, decision) in created_clip_ids.iter().zip(decisions) {
        if let Some(decision) = decision {
            tl.apply_channel_decision_to_clip(clip_id, decision);
        }
    }
    state.audio_engine.update_timeline(tl.clone());
    let mut timeline_payload = state.timeline_payload(&tl);
    timeline_payload.created_clip_ids = Some(created_clip_ids);
    timeline_payload.project = Some(state.project_meta_payload());
    timeline_payload
}

pub(super) fn remove_clip(
    state: State<'_, AppState>,
    clip_id: String,
) -> models::TimelineStatePayload {
    remove_clips(state, vec![clip_id])
}

pub(super) fn remove_clips(
    state: State<'_, AppState>,
    clip_ids: Vec<String>,
) -> models::TimelineStatePayload {
    for clip_id in &clip_ids {
        formant_cache::cancel_formant_rebuild_generation(clip_id);
    }
    let mut tl = state.timeline.lock_or_recover();
    state.checkpoint_timeline(&tl, crate::state::HistoryOp::RemoveClip);

    // Ripple edit: info of the clips being deleted, before deletion (shift amount and track owner).
    let (ripple_mode, ripple_link) = ripple_settings(&state);
    let mut affected_root_tracks: HashSet<String> = HashSet::new();
    let mut origin = f64::INFINITY;
    let mut old_right_edge = f64::NEG_INFINITY;
    let mut removed_tracks: HashSet<String> = HashSet::new();
    let mut found_any = false;

    for clip_id in &clip_ids {
        if let Some(clip) = tl.clips.iter().find(|c| c.id == *clip_id) {
            found_any = true;
            origin = origin.min(clip.start_sec);
            old_right_edge = old_right_edge.max(clip.start_sec + clip.length_sec);
            removed_tracks.insert(clip.track_id.clone());
            if let Some(root_id) = tl.resolve_root_track_id(&clip.track_id) {
                affected_root_tracks.insert(root_id);
            }
        }
    }

    let edited: Vec<&str> = clip_ids.iter().map(|s| s.as_str()).collect();
    tl.remove_clips(&clip_ids);

    // Ripple edit: after deletion close up the timeline; later clips shift left
    // (origin - old_right_edge).
    if ripple_mode != crate::state::RippleMode::Off && found_any {
        let delta = origin - old_right_edge;
        let affected_tracks = match ripple_mode {
            crate::state::RippleMode::All => None,
            crate::state::RippleMode::Track => Some(removed_tracks),
            crate::state::RippleMode::Off => None,
        };
        let shifted = tl.ripple_shift_clips(
            &edited,
            affected_tracks.as_ref(),
            origin,
            delta,
            ripple_link,
        );
        for clip_id in shifted {
            if let Some(clip) = tl.clips.iter().find(|c| c.id == clip_id) {
                if let Some(root_id) = tl.resolve_root_track_id(&clip.track_id) {
                    affected_root_tracks.insert(root_id);
                }
            }
        }
    }

    state.audio_engine.update_timeline(tl.clone());
    let mut payload = state.timeline_payload(&tl);
    payload.project = Some(state.project_meta_payload());
    drop(tl);
    for root_id in affected_root_tracks {
        pitch_analysis::maybe_schedule_pitch_orig(&state.timeline, &root_id);
    }
    payload
}

pub(super) fn move_clip(
    state: State<'_, AppState>,
    clip_id: String,
    start_sec: f64,
    track_id: Option<String>,
    move_linked_params: Option<bool>,
) -> models::TimelineStatePayload {
    move_clips(
        state,
        vec![crate::state::MoveClipPayload {
            clip_id,
            start_sec,
            track_id,
            ..Default::default()
        }],
        move_linked_params,
    )
}

pub(super) fn move_clips(
    state: State<'_, AppState>,
    moves: Vec<crate::state::MoveClipPayload>,
    move_linked_params: Option<bool>,
) -> models::TimelineStatePayload {
    // The default is the CURRENT setting, not false: "lock param lines" is a user preference, not
    // a per-command intent. The frontend no longer sends it; the backend reads the setting here,
    // the same source of truth as the plugin's `ParameterAtlas::anchor_is_locked`.
    let move_linked_params =
        move_linked_params.unwrap_or_else(|| state.ui_settings_snapshot().lock_param_lines);
    let payload = {
        let mut tl = state.timeline.lock_or_recover();
        state.checkpoint_timeline(&tl, crate::state::HistoryOp::MoveClip);

        // Ripple edit: record the pre-move state of the edited clip (start / right edge / track).
        let (ripple_mode, ripple_link) = ripple_settings(&state);
        let mut affected_root_tracks: HashSet<String> = HashSet::new();
        let before: HashMap<String, (String, f64, f64)> = moves
            .iter()
            .filter_map(|m| {
                tl.clips.iter().find(|c| c.id == m.clip_id).map(|c| {
                    (
                        c.id.clone(),
                        (c.track_id.clone(), c.start_sec, c.length_sec),
                    )
                })
            })
            .collect();

        // Root of the track before the move (a track change also re-analyzes the old root).
        for (track_id, _, _) in before.values() {
            if let Some(root_id) = tl.resolve_root_track_id(track_id) {
                affected_root_tracks.insert(root_id);
            }
        }

        tl.move_clips(&moves, move_linked_params);

        // The auto-crossfade target is committed with the SAME move: geometry + auto fade share one
        // checkpoint (a second checkpoint:false command after the geometry had timing / host
        // undo-block holes, see autoCrossfade.ts).
        let auto_fade_updates: Vec<crate::state::BulkClipStatePatch> = moves
            .iter()
            .filter(|m| m.auto_fade_in_sec.is_some() || m.auto_fade_out_sec.is_some())
            .map(|m| crate::state::BulkClipStatePatch {
                clip_id: m.clip_id.clone(),
                patch: crate::state::ClipStatePatch {
                    auto_fade_in_sec: m.auto_fade_in_sec,
                    auto_fade_out_sec: m.auto_fade_out_sec,
                    ..Default::default()
                },
            })
            .collect();
        if !auto_fade_updates.is_empty() {
            tl.patch_clips_state_configured(&auto_fade_updates);
        }

        // Ripple edit: shift later clips by the change of the edited region's right edge.
        if ripple_mode != crate::state::RippleMode::Off && !before.is_empty() {
            let origin = before
                .values()
                .map(|(_, s, _)| *s)
                .fold(f64::INFINITY, f64::min);
            let old_right_edge = before
                .values()
                .map(|(_, s, l)| *s + *l)
                .fold(f64::NEG_INFINITY, f64::max);
            let new_right_edge = moves
                .iter()
                .filter_map(|m| {
                    tl.clips
                        .iter()
                        .find(|c| c.id == m.clip_id)
                        .map(|c| c.start_sec + c.length_sec)
                })
                .fold(f64::NEG_INFINITY, f64::max);
            let delta = new_right_edge - old_right_edge;

            let affected_tracks = match ripple_mode {
                crate::state::RippleMode::All => None,
                crate::state::RippleMode::Track => Some(
                    before
                        .values()
                        .map(|(t, _, _)| t.clone())
                        .collect::<HashSet<String>>(),
                ),
                crate::state::RippleMode::Off => None,
            };
            let edited: Vec<&str> = before.keys().map(|s| s.as_str()).collect();
            let shifted = tl.ripple_shift_clips(
                &edited,
                affected_tracks.as_ref(),
                origin,
                delta,
                ripple_link,
            );
            for clip_id in shifted {
                if let Some(clip) = tl.clips.iter().find(|c| c.id == clip_id) {
                    if let Some(root_id) = tl.resolve_root_track_id(&clip.track_id) {
                        affected_root_tracks.insert(root_id);
                    }
                }
            }
        }

        // The new root after the move must be re-analyzed too.
        for m in &moves {
            if let Some(clip) = tl.clips.iter().find(|c| c.id == m.clip_id) {
                if let Some(root_id) = tl.resolve_root_track_id(&clip.track_id) {
                    affected_root_tracks.insert(root_id);
                }
            }
        }

        state.audio_engine.update_timeline(tl.clone());
        let mut payload = state.timeline_payload(&tl);
        payload.project = Some(state.project_meta_payload());
        drop(tl);

        for root_id in affected_root_tracks {
            pitch_analysis::maybe_schedule_pitch_orig(&state.timeline, &root_id);
        }
        payload
    };
    payload
}

pub(super) fn get_clip_linked_params(
    state: State<'_, AppState>,
    clip_id: String,
) -> serde_json::Value {
    let mut tl = state.timeline.lock_or_recover();
    match tl.extract_clip_linked_params(&clip_id) {
        Some(linked_params) => serde_json::json!({
            "ok": true,
            "linkedParams": linked_params,
        }),
        None => serde_json::json!({
            "ok": false,
            "error": ErrorCode::ClipNotFound.code(),
        }),
    }
}

pub(super) fn apply_clip_linked_params(
    state: State<'_, AppState>,
    clip_id: String,
    linked_params: crate::state::LinkedParamCurvesPayload,
) -> models::TimelineStatePayload {
    let mut tl = state.timeline.lock_or_recover();
    state.checkpoint_timeline(&tl, crate::state::HistoryOp::ApplyLinkedParams);
    tl.apply_linked_params_to_clip(&clip_id, &linked_params);
    state.audio_engine.update_timeline(tl.clone());
    let mut payload = state.timeline_payload(&tl);
    payload.project = Some(state.project_meta_payload());
    payload
}

pub(super) fn set_clip_state(
    state: State<'_, AppState>,
    clip_id: String,
    name: Option<String>,
    start_sec: Option<f64>,
    length_sec: Option<f64>,
    // Take-level gain (take property panel). Kept apart from `item_gain`: they are two knobs in
    // REAPER; merged into one number they cannot be separated (see `ClipStatePatch::take_gain`).
    take_gain: Option<f32>,
    muted: Option<bool>,
    source_start_sec: Option<f64>,
    source_end_sec: Option<f64>,
    playback_rate: Option<f32>,
    clip_playback_rate: Option<f32>,
    reversed: Option<bool>,
    loop_enabled: Option<bool>,
    snap_offset_sec: Option<f64>,
    fade_in_sec: Option<f64>,
    fade_out_sec: Option<f64>,
    fade_in_shape: Option<f64>,
    fade_out_shape: Option<f64>,
    fade_in_dir: Option<f64>,
    fade_out_dir: Option<f64>,
    auto_fade_in_sec: Option<f64>,
    auto_fade_out_sec: Option<f64>,
    color: Option<String>,
    formant_morph: Option<crate::state::ClipFormantMorph>,
    checkpoint: Option<bool>,
    // Fade S axis: a host-only axis of REAPER >= 7.81. The standalone app has none (it uses its
    // own curvature axis) and the frontend does not send it there; pass-through only, to keep the
    // command signatures of both ends equal.
    fade_in_s: Option<f64>,
    fade_out_s: Option<f64>,
    // Item-level gain (timeline knob; REAPER D_VOL). Appended last, see the command layer note.
    item_gain: Option<f32>,
) -> models::TimelineStatePayload {
    let mut tl = state.timeline.lock_or_recover();
    let previous_clip = tl.clips.iter().find(|clip| clip.id == clip_id).cloned();
    // checkpoint defaults to true; pass false to suppress the undo checkpoint (useful for several
    // operations inside one undo group)
    let do_checkpoint = checkpoint.unwrap_or(true);
    if do_checkpoint {
        state.checkpoint_timeline(&tl, crate::state::HistoryOp::EditClip);
    }
    tl.patch_clip_state_configured(
        &clip_id,
        crate::state::ClipStatePatch {
            name,
            start_sec,
            length_sec,
            take_gain,
            item_gain,
            muted,
            source_start_sec,
            source_end_sec,
            playback_rate,
            clip_playback_rate,
            reversed,
            loop_enabled,
            snap_offset_sec,
            fade_in_sec,
            fade_out_sec,
            fade_in_shape,
            fade_out_shape,
            fade_in_dir,
            fade_out_dir,
            // The S parameter is a REAPER 7.81+ host axis; the standalone app uses its own
            // curvature axis.
            fade_in_s,
            fade_out_s,
            auto_fade_in_sec,
            auto_fade_out_sec,
            color,
            formant_morph,
            // Single-Clip channel mode goes through `set_clip_take_channel_mode` (can target a
            // specific Take); bulk goes through the patch field of `set_clips_state_bulk`.
            channel_mode: None,
            // Host item grouping fields are for the plugin bridge only; the standalone app keeps
            // its own grouping semantics and sends no host group ID.
            host_group_id: None,
        },
    );
    // Ripple edit (auto-follow): when start/length changes (right-edge shift), shift later clips.
    let mut ripple_root_track_ids: HashSet<String> = HashSet::new();
    if start_sec.is_some() || length_sec.is_some() {
        let (ripple_mode, ripple_link) = ripple_settings(&state);
        if ripple_mode != crate::state::RippleMode::Off {
            if let Some(before_clip) = previous_clip.as_ref() {
                let old_end = before_clip.start_sec + before_clip.length_sec;
                if let Some(after) = tl.clips.iter().find(|c| c.id == clip_id) {
                    let new_end = after.start_sec + after.length_sec;
                    let delta = new_end - old_end;
                    if delta.abs() > 1e-9 {
                        let affected_tracks = match ripple_mode {
                            crate::state::RippleMode::All => None,
                            crate::state::RippleMode::Track => {
                                Some(HashSet::from([before_clip.track_id.clone()]))
                            }
                            crate::state::RippleMode::Off => None,
                        };
                        let shifted = tl.ripple_shift_clips(
                            &[clip_id.as_str()],
                            affected_tracks.as_ref(),
                            before_clip.start_sec,
                            delta,
                            ripple_link,
                        );
                        for shifted_id in shifted {
                            if let Some(clip) = tl.clips.iter().find(|c| c.id == shifted_id) {
                                if let Some(root_id) = tl.resolve_root_track_id(&clip.track_id) {
                                    ripple_root_track_ids.insert(root_id);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    let next_clip = tl.clips.iter().find(|clip| clip.id == clip_id).cloned();
    let root_track_id = tl
        .clips
        .iter()
        .find(|c| c.id == clip_id)
        .map(|c| c.track_id.clone())
        .and_then(|tid| tl.resolve_root_track_id(&tid));
    state.audio_engine.update_timeline(tl.clone());
    let mut payload = state.timeline_payload(&tl);
    payload.project = Some(state.project_meta_payload());
    drop(tl);

    if let Some(root_id) = root_track_id {
        pitch_analysis::maybe_schedule_pitch_orig(&state.timeline, &root_id);
    }
    for root_id in ripple_root_track_ids {
        pitch_analysis::maybe_schedule_pitch_orig(&state.timeline, &root_id);
    }
    if let Some(next_clip) = next_clip {
        if clip_formant_rebuild_needs_refresh(previous_clip.as_ref(), &next_clip) {
            schedule_clip_formant_rebuild(&state, next_clip);
        }
    }
    payload
}

pub(super) fn set_clips_state_bulk(
    state: &AppState,
    updates: Vec<crate::state::BulkClipStatePatch>,
    checkpoint: Option<bool>,
    preview_gesture_id: Option<String>,
) -> models::TimelineStatePayload {
    let mut tl = state.timeline.lock_or_recover();
    if checkpoint.unwrap_or(true) {
        state.checkpoint_timeline(&tl, crate::state::HistoryOp::EditClip);
    } else if !state.history_step_is_open() {
        // Hard constraint: checkpoint:false means "merge into the current unsealed step". Without
        // one, writing anyway makes the change permanently un-undoable (silent data loss). Reject
        // rather than quietly add a step: that would change the undo boundary behind the caller.
        return crate::commands::common::timeline_error_payload(
            "checkpoint:false without an open step",
        );
    }
    // Ripple edit (auto-follow, defensive): applies when a bulk update carries start/length
    // changes. The frontend's set_clips_state_bulk sends only gain/muted/fades today and never
    // triggers it; this covers future "multi-select resize" calls. Each resized clip shifts later
    // clips by its own right-edge displacement.
    let resized_before: Vec<(String, String, f64, f64)> = updates
        .iter()
        .filter(|u| u.patch.start_sec.is_some() || u.patch.length_sec.is_some())
        .filter_map(|u| {
            tl.clips.iter().find(|c| c.id == u.clip_id).map(|c| {
                (
                    u.clip_id.clone(),
                    c.track_id.clone(),
                    c.start_sec,
                    c.start_sec + c.length_sec,
                )
            })
        })
        .collect();

    tl.patch_clips_state_configured(&updates);

    // A channel-mode change alters the render input semantics (render hash / formant key / HNSEP
    // channel bit): invalidate the related caches wholesale and reschedule analysis, as in
    // `set_clip_take_channel_mode`. Other fields (gain / fade / position...) do not affect these
    // caches; skip them to avoid recomputation.
    for update in &updates {
        if update.patch.channel_mode.is_some() {
            invalidate_take_related_caches(&update.clip_id);
            maybe_schedule_formant_rebuild(state, &tl, &update.clip_id);
        }
    }

    let mut root_track_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
    for update in &updates {
        if let Some(clip) = tl.clips.iter().find(|c| c.id == update.clip_id) {
            if let Some(root) = tl.resolve_root_track_id(&clip.track_id) {
                root_track_ids.insert(root);
            }
        }
    }

    let (ripple_mode, ripple_link) = ripple_settings(state);
    let mut ripple_roots: HashSet<String> = HashSet::new();
    if ripple_mode != crate::state::RippleMode::Off && !resized_before.is_empty() {
        // Region ripple: treat the batch-resized clips as one "edit region": origin = its leftmost
        // start, shift = net displacement of its right edge, applied once to later clips so
        // followers are not shifted repeatedly (same single-ripple semantics as move/delete).
        let origin = resized_before
            .iter()
            .map(|(_, _, s, _)| *s)
            .fold(f64::INFINITY, f64::min);
        let old_right_edge = resized_before
            .iter()
            .map(|(_, _, _, e)| *e)
            .fold(f64::NEG_INFINITY, f64::max);
        let mut new_right_edge = old_right_edge;
        for (clip_id, _, _, _) in &resized_before {
            if let Some(after) = tl.clips.iter().find(|c| c.id == *clip_id) {
                new_right_edge = new_right_edge.max(after.start_sec + after.length_sec);
            }
        }
        let delta = new_right_edge - old_right_edge;
        if delta.abs() > 1e-9 {
            let edited: Vec<&str> = resized_before
                .iter()
                .map(|(id, _, _, _)| id.as_str())
                .collect();
            let affected_tracks = match ripple_mode {
                crate::state::RippleMode::All => None,
                crate::state::RippleMode::Track => Some(
                    resized_before
                        .iter()
                        .map(|(_, track_id, _, _)| track_id.clone())
                        .collect::<HashSet<String>>(),
                ),
                crate::state::RippleMode::Off => None,
            };
            let shifted = tl.ripple_shift_clips(
                &edited,
                affected_tracks.as_ref(),
                origin,
                delta,
                ripple_link,
            );
            for shifted_id in shifted {
                if let Some(clip) = tl.clips.iter().find(|c| c.id == shifted_id) {
                    if let Some(root) = tl.resolve_root_track_id(&clip.track_id) {
                        ripple_roots.insert(root);
                    }
                }
            }
        }
    }

    state.audio_engine.update_timeline(tl.clone());
    if let Some(gesture_id) = preview_gesture_id {
        state.audio_engine.clear_gain_preview(gesture_id);
    }
    // Scoped payload: return only the changed clips. A whole-project reply on Slip release
    // (every clip's full MIDI note array) is deserialized on the WebView main thread, and the
    // stall grows with project size.
    let touched: Vec<String> = updates.iter().map(|u| u.clip_id.clone()).collect();
    let mut payload = state.timeline_payload_scoped(&tl, &touched);
    payload.project = Some(state.project_meta_payload());
    drop(tl);
    for root in &root_track_ids {
        pitch_analysis::maybe_schedule_pitch_orig(&state.timeline, root);
    }
    for root in ripple_roots {
        pitch_analysis::maybe_schedule_pitch_orig(&state.timeline, &root);
    }
    payload
}

pub(crate) fn invalidate_take_related_caches(clip_id: &str) {
    synth_clip_cache::invalidate_clip_all_caches(clip_id);
    formant_cache::invalidate_formant_cache_for_clip(clip_id);
    if let Ok(mut mgr) = clip_rendering_state::global_clip_rendering_state().lock() {
        mgr.remove_state(clip_id);
    }
    // The HNSEP cache is hashed by clip_id+length and cannot see a Take switch (an equal-length
    // Take would hit the old Take's harmonic/noise stems). Take ops are rare: clear it wholesale.
    hifishifter_kernel::hnsep_onnx::clear_separation_cache();
}

/// Common error payload of the take commands (may carry a real missing-file list).
fn take_error_payload(
    state: &AppState,
    message: impl Into<String>,
) -> models::TimelineStatePayload {
    take_error_payload_with_missing(state, message, Vec::new())
}

fn take_error_payload_with_missing(
    state: &AppState,
    message: impl Into<String>,
    missing_files: Vec<String>,
) -> models::TimelineStatePayload {
    let mut payload = models::TimelineStatePayload {
        ok: false,
        tracks: vec![],
        clips: vec![],
        created_clip_ids: None,
        created_track_ids: None,
        selected_track_id: None,
        selected_clip_id: None,
        bpm: 120.0,
        playhead_sec: 0.0,
        project_sec: None,
        project: None,
        missing_files: {
            let mut files = vec![message.into()];
            files.extend(missing_files);
            Some(files)
        },
        disabled_group_ids: vec![],
        tempo_map: None,
        undo_depth: None,
        redo_depth: None,
        notes_markdown: None,
        param_selection_restore: None,
        // Synthetic payload (error / placeholder): carries no version, so the frontend never
        // overwrites real state with it.
        revision: None,
        params_revision: None,
        scope_clip_ids: None,
    };
    payload.project = Some(state.project_meta_payload());
    payload
}

/// If the clip has formant morph enabled, schedules a background pre-rebuild after its content
/// changes (e.g. a Take switch); otherwise the next snapshot build runs the whole formant
/// computation on the render thread and the first playback after a take switch stutters.
pub(crate) fn maybe_schedule_formant_rebuild(
    state: &AppState,
    tl: &crate::state::TimelineState,
    clip_id: &str,
) {
    if let Some(clip) = tl.clips.iter().find(|c| c.id == clip_id) {
        if clip.formant_morph.as_ref().is_some_and(|f| f.enabled) && clip.source_path().is_some() {
            schedule_clip_formant_rebuild(state, clip.clone());
        }
    }
}

pub(super) fn set_clip_active_take(
    state: State<'_, AppState>,
    clip_id: String,
    take_id: String,
    checkpoint: Option<bool>,
) -> models::TimelineStatePayload {
    let mut tl = state.timeline.lock_or_recover();
    // Validate first, checkpoint after: a failure path leaves no empty undo step.
    {
        let Some(clip) = tl.clips.iter().find(|c| c.id == clip_id) else {
            drop(tl);
            return take_error_payload(&state, format!("clip not found: {clip_id}"));
        };
        if !clip.takes.iter().any(|t| t.id == take_id) {
            drop(tl);
            return take_error_payload(&state, format!("take not found: {take_id}"));
        }
    }
    if checkpoint.unwrap_or(true) {
        state.checkpoint_timeline(&tl, crate::state::HistoryOp::TakeSwitch);
    }
    let track_id = {
        let clip = tl
            .clips
            .iter_mut()
            .find(|c| c.id == clip_id)
            .expect("clip existence verified above");
        let track_id = clip.track_id.clone();
        let switch_result = clip.switch_active_take(&take_id);
        if let Err(err) = switch_result {
            drop(tl);
            return take_error_payload(&state, err);
        }
        track_id
    };
    let root_track_id = tl.resolve_root_track_id(&track_id);

    invalidate_take_related_caches(&clip_id);
    maybe_schedule_formant_rebuild(&state, &tl, &clip_id);
    state.audio_engine.update_timeline(tl.clone());
    let mut payload = state.timeline_payload(&tl);
    payload.project = Some(state.project_meta_payload());
    drop(tl);

    if let Some(root_id) = root_track_id {
        pitch_analysis::maybe_schedule_pitch_orig(&state.timeline, &root_id);
    }
    payload
}

pub(super) fn cycle_clip_takes(
    state: State<'_, AppState>,
    clip_ids: Vec<String>,
    direction: i32,
    checkpoint: Option<bool>,
) -> models::TimelineStatePayload {
    let mut tl = state.timeline.lock_or_recover();
    let target_ids: HashSet<&str> = clip_ids.iter().map(|s| s.as_str()).collect();
    let will_change = tl
        .clips
        .iter()
        .any(|c| target_ids.contains(c.id.as_str()) && c.takes.len() > 1);
    // A no-op when every target has a single take: no checkpoint, no engine refresh.
    if will_change && checkpoint.unwrap_or(true) {
        state.checkpoint_timeline(&tl, crate::state::HistoryOp::TakeSwitch);
    }
    let mut changed: Vec<(String, String)> = Vec::new();
    for clip in &mut tl.clips {
        if !target_ids.contains(clip.id.as_str()) {
            continue;
        }
        if clip.cycle_active_take(direction) {
            changed.push((clip.id.clone(), clip.track_id.clone()));
        }
    }
    if changed.is_empty() {
        // Pure no-op (all selected clips have one take): keep the existing silent no-op semantics,
        // no checkpoint, no engine refresh, just return the current state.
        let mut payload = state.timeline_payload(&tl);
        payload.project = Some(state.project_meta_payload());
        drop(tl);
        return payload;
    }
    let mut roots: HashSet<String> = HashSet::new();
    for (_, track_id) in &changed {
        if let Some(root) = tl.resolve_root_track_id(track_id) {
            roots.insert(root);
        }
    }
    let changed_ids: Vec<String> = changed.into_iter().map(|(id, _)| id).collect();
    for clip_id in &changed_ids {
        invalidate_take_related_caches(clip_id);
        maybe_schedule_formant_rebuild(&state, &tl, clip_id);
    }
    state.audio_engine.update_timeline(tl.clone());
    let mut payload = state.timeline_payload(&tl);
    payload.project = Some(state.project_meta_payload());
    drop(tl);
    for root in roots {
        pitch_analysis::maybe_schedule_pitch_orig(&state.timeline, &root);
    }
    payload
}

pub(super) fn pack_clips_into_takes(
    state: State<'_, AppState>,
    clip_ids: Vec<String>,
    checkpoint: Option<bool>,
) -> models::TimelineStatePayload {
    let mut tl = state.timeline.lock_or_recover();
    if checkpoint.unwrap_or(true) {
        state.checkpoint_timeline(&tl, crate::state::HistoryOp::TakePack);
    }
    let created = tl.pack_clips_into_takes(&clip_ids);
    let Some(clip_id) = created else {
        drop(tl);
        return take_error_payload(&state, "pack clips into takes failed");
    };
    invalidate_take_related_caches(&clip_id);
    // Packing creates fresh clip ids: reschedule pitch analysis for the root track and pre-rebuild
    // the cache when formant morph is enabled.
    let root_track_id = tl
        .clips
        .iter()
        .find(|c| c.id == clip_id)
        .map(|c| c.track_id.clone())
        .and_then(|t| tl.resolve_root_track_id(&t));
    maybe_schedule_formant_rebuild(&state, &tl, &clip_id);
    state.audio_engine.update_timeline(tl.clone());
    let mut payload = state.timeline_payload(&tl);
    payload.created_clip_ids = Some(vec![clip_id]);
    payload.project = Some(state.project_meta_payload());
    drop(tl);
    if let Some(root) = root_track_id {
        pitch_analysis::maybe_schedule_pitch_orig(&state.timeline, &root);
    }
    payload
}

pub(super) fn explode_clip_takes(
    state: State<'_, AppState>,
    clip_id: String,
    checkpoint: Option<bool>,
) -> models::TimelineStatePayload {
    let mut tl = state.timeline.lock_or_recover();
    if checkpoint.unwrap_or(true) {
        state.checkpoint_timeline(&tl, crate::state::HistoryOp::TakeExplode);
    }
    let created = tl.explode_clip_takes(&clip_id);
    for id in &created {
        invalidate_take_related_caches(id);
        // The new clip inherits the source clip's formant_morph: content is already materialized
        // with the take, and pre-rebuilding avoids a one-off stall computing formants on the render
        // thread at first playback.
        maybe_schedule_formant_rebuild(&state, &tl, id);
    }
    // Every new clip produced by unpacking needs its own pitch-analysis scheduling.
    let mut roots: HashSet<String> = HashSet::new();
    for id in &created {
        if let Some(clip) = tl.clips.iter().find(|c| c.id == *id) {
            if let Some(root) = tl.resolve_root_track_id(&clip.track_id) {
                roots.insert(root);
            }
        }
    }
    state.audio_engine.update_timeline(tl.clone());
    let mut payload = state.timeline_payload(&tl);
    if !created.is_empty() {
        payload.created_clip_ids = Some(created);
    }
    payload.project = Some(state.project_meta_payload());
    drop(tl);
    for root in roots {
        pitch_analysis::maybe_schedule_pitch_orig(&state.timeline, &root);
    }
    payload
}

pub(super) fn duplicate_clip_take(
    state: State<'_, AppState>,
    clip_id: String,
    take_id: String,
    checkpoint: Option<bool>,
) -> models::TimelineStatePayload {
    let mut tl = state.timeline.lock_or_recover();
    // Validate first, then checkpoint.
    {
        let Some(clip) = tl.clips.iter().find(|c| c.id == clip_id) else {
            drop(tl);
            return take_error_payload(&state, format!("clip not found: {clip_id}"));
        };
        if clip.take(&take_id).is_none() {
            drop(tl);
            return take_error_payload(&state, format!("take not found: {take_id}"));
        }
    }
    if checkpoint.unwrap_or(true) {
        state.checkpoint_timeline(&tl, crate::state::HistoryOp::TakeDuplicate);
    }
    if let Some(clip) = tl.clips.iter_mut().find(|c| c.id == clip_id) {
        let source = clip
            .take(&take_id)
            .cloned()
            .expect("take existence verified above");
        let mut copy = source;
        copy.id = crate::state::new_id("take");
        copy.name = if copy.name.trim().is_empty() {
            "Take Copy".to_string()
        } else {
            format!("{} Copy", copy.name)
        };
        clip.add_take(copy);
    }
    state.audio_engine.update_timeline(tl.clone());
    let mut payload = state.timeline_payload(&tl);
    payload.project = Some(state.project_meta_payload());
    payload
}

pub(super) fn remove_clip_take(
    state: State<'_, AppState>,
    clip_id: String,
    take_id: String,
    checkpoint: Option<bool>,
) -> models::TimelineStatePayload {
    let mut tl = state.timeline.lock_or_recover();
    // Validate first, then checkpoint; report a failure instead of returning an ok:true no-op.
    let removing_active = match tl.clips.iter().find(|c| c.id == clip_id) {
        Some(clip) => {
            if clip.takes.len() <= 1 {
                drop(tl);
                return take_error_payload(&state, "cannot remove the last take");
            }
            if !clip.takes.iter().any(|t| t.id == take_id) {
                drop(tl);
                return take_error_payload(&state, format!("take not found: {take_id}"));
            }
            clip.active_take_id.as_deref() == Some(take_id.as_str())
        }
        None => {
            drop(tl);
            return take_error_payload(&state, format!("clip not found: {clip_id}"));
        }
    };
    if checkpoint.unwrap_or(true) {
        state.checkpoint_timeline(&tl, crate::state::HistoryOp::TakeRemove);
    }
    if let Some(clip) = tl.clips.iter_mut().find(|c| c.id == clip_id) {
        // Validation passed, so only a concurrent race can fail; a failure only degrades to a
        // debug log.
        if let Err(error) = clip.remove_take(&take_id) {
            log::debug!("[timeline] remove_take({clip_id}, {take_id}) rejected: {error}");
        }
    }
    invalidate_take_related_caches(&clip_id);
    let root_track_id = tl
        .clips
        .iter()
        .find(|c| c.id == clip_id)
        .map(|c| c.track_id.clone())
        .and_then(|t| tl.resolve_root_track_id(&t));
    // Removing the active take switches to the first take: content really changes, reschedule
    // analysis. Removing an inactive take changes nothing audible; skip to avoid recomputation.
    let schedule_pitch = removing_active;
    if removing_active {
        maybe_schedule_formant_rebuild(&state, &tl, &clip_id);
    }
    state.audio_engine.update_timeline(tl.clone());
    let mut payload = state.timeline_payload(&tl);
    payload.project = Some(state.project_meta_payload());
    drop(tl);
    if schedule_pitch {
        if let Some(root) = root_track_id {
            pitch_analysis::maybe_schedule_pitch_orig(&state.timeline, &root);
        }
    }
    payload
}

pub(super) fn rename_clip_take(
    state: State<'_, AppState>,
    clip_id: String,
    take_id: String,
    name: String,
    checkpoint: Option<bool>,
) -> models::TimelineStatePayload {
    let mut tl = state.timeline.lock_or_recover();
    {
        let Some(clip) = tl.clips.iter().find(|c| c.id == clip_id) else {
            drop(tl);
            return take_error_payload(&state, format!("clip not found: {clip_id}"));
        };
        if clip.take(&take_id).is_none() {
            drop(tl);
            return take_error_payload(&state, format!("take not found: {take_id}"));
        }
    }
    if checkpoint.unwrap_or(true) {
        state.checkpoint_timeline(&tl, crate::state::HistoryOp::TakeRename);
    }
    if let Some(clip) = tl.clips.iter_mut().find(|c| c.id == clip_id) {
        if let Err(error) = clip.rename_take(&take_id, &name) {
            log::debug!("[timeline] rename_take({clip_id}, {take_id}) rejected: {error}");
        }
    }
    state.audio_engine.update_timeline(tl.clone());
    let mut payload = state.timeline_payload(&tl);
    payload.project = Some(state.project_meta_payload());
    payload
}

/// Flips the playback direction of a SINGLE Take (reverse <-> forward).
///
/// Unlike Clip-level "reverse" this is a content operation on one Take, unaffected by the "edit
/// all Takes in sync" setting; on a flip the source window / Loop anchor are converted by that
/// Take's consumed window (see `flip_take_playback_direction`).
pub(super) fn set_clip_take_reversed(
    state: State<'_, AppState>,
    clip_id: String,
    take_id: String,
    reversed: bool,
    checkpoint: Option<bool>,
) -> models::TimelineStatePayload {
    let mut tl = state.timeline.lock_or_recover();
    // Validate first, checkpoint after: a failure path leaves no empty undo step.
    {
        let Some(clip) = tl.clips.iter().find(|c| c.id == clip_id) else {
            drop(tl);
            return take_error_payload(&state, format!("clip not found: {clip_id}"));
        };
        if clip.take(&take_id).is_none() {
            drop(tl);
            return take_error_payload(&state, format!("take not found: {take_id}"));
        }
    }
    if checkpoint.unwrap_or(true) {
        state.checkpoint_timeline(&tl, crate::state::HistoryOp::TakeReverse);
    }
    let flipped_active = tl
        .set_clip_take_reversed(&clip_id, &take_id, reversed)
        .unwrap_or(false);
    invalidate_take_related_caches(&clip_id);
    let root_track_id = tl
        .clips
        .iter()
        .find(|c| c.id == clip_id)
        .map(|c| c.track_id.clone())
        .and_then(|t| tl.resolve_root_track_id(&t));
    // Flipping the active take changes audible content: reschedule analysis. An inactive take
    // changes nothing audible: skip (same as remove_clip_take).
    if flipped_active {
        maybe_schedule_formant_rebuild(&state, &tl, &clip_id);
    }
    state.audio_engine.update_timeline(tl.clone());
    let mut payload = state.timeline_payload(&tl);
    payload.project = Some(state.project_meta_payload());
    drop(tl);
    if flipped_active {
        if let Some(root) = root_track_id {
            pitch_analysis::maybe_schedule_pitch_orig(&state.timeline, &root);
        }
    }
    payload
}

pub(super) fn set_clip_take_channel_mode(
    state: State<'_, AppState>,
    clip_id: String,
    take_id: String,
    channel_mode: i32,
    checkpoint: Option<bool>,
) -> models::TimelineStatePayload {
    let mut tl = state.timeline.lock_or_recover();
    // Validate first, checkpoint after: a failure path leaves no empty undo step.
    {
        let Some(clip) = tl.clips.iter().find(|c| c.id == clip_id) else {
            drop(tl);
            return take_error_payload(&state, format!("clip not found: {clip_id}"));
        };
        if clip.take(&take_id).is_none() {
            drop(tl);
            return take_error_payload(&state, format!("take not found: {take_id}"));
        }
    }
    if checkpoint.unwrap_or(true) {
        state.checkpoint_timeline(&tl, crate::state::HistoryOp::TakeChannelMode);
    }
    let active_changed = tl
        .set_clip_take_channel_mode(&clip_id, &take_id, channel_mode)
        .unwrap_or(false);
    // A mode change alters the render input semantics (render hash / stretch key / formant key all
    // include the mode): invalidate related caches wholesale, as for reversed.
    invalidate_take_related_caches(&clip_id);
    let root_track_id = tl
        .clips
        .iter()
        .find(|c| c.id == clip_id)
        .map(|c| c.track_id.clone())
        .and_then(|t| tl.resolve_root_track_id(&t));
    // An active take's mode change alters the conditioned analysis input: reschedule analysis. An
    // inactive take changes nothing audible: skip.
    if active_changed {
        maybe_schedule_formant_rebuild(&state, &tl, &clip_id);
    }
    state.audio_engine.update_timeline(tl.clone());
    let mut payload = state.timeline_payload(&tl);
    payload.project = Some(state.project_meta_payload());
    drop(tl);
    if active_changed {
        if let Some(root) = root_track_id {
            pitch_analysis::maybe_schedule_pitch_orig(&state.timeline, &root);
        }
    }
    payload
}

/// Scans and (optionally) folds "fake stereo" Takes to mono.
///
/// `clip_ids = None` means the whole project; `dry_run = true` only reports so the UI can show the
/// result before the user confirms.
///
/// Shares the three-phase kernel of `channel_scan` with the background scan (locked snapshot,
/// unlocked decision, locked write-back), with three differences:
/// - Takes with a settled verdict are re-judged too (an explicit rescan, not gap filling);
/// - it runs with detection semantics, ignoring the import policy `off`/`alwaysMono` (see
///   `ChannelImportPolicy::for_explicit_scan`): `off` would make the command silently do nothing,
///   `alwaysMono` would fold true stereo indiscriminately;
/// - it leaves one undo step (an explicit user action must be undoable; background migration not).
///
/// Takes with a TRUSTED user seal (the user explicitly chose a channel mode and it was recorded)
/// are excluded in `collect_targets`, so a rescan never overrides the user's choice.
pub(super) fn scan_and_convert_fake_stereo(
    state: State<'_, AppState>,
    clip_ids: Option<Vec<String>>,
    dry_run: Option<bool>,
) -> models::FakeStereoScanPayload {
    let dry_run = dry_run.unwrap_or(false);
    // Explicit command: keep the user's tuned window / tolerance / target mode but force
    // "detection" semantics.
    let policy = config::channel_import_policy().for_explicit_scan();

    // -- Phase 1 (short lock): take the candidate snapshot --
    let (targets, eligibility) = {
        let tl = state.timeline.lock_or_recover();
        let filter: Option<std::collections::HashSet<String>> =
            clip_ids.as_ref().map(|ids| ids.iter().cloned().collect());
        // Explicit command: the user's channel-mode choice does not veto this scan (see
        // `collect_targets`).
        let selection = crate::commands::channel_scan::collect_targets(
            &tl,
            filter.as_ref(),
            &policy,
            true,
            false,
        );
        (selection.targets, selection.eligibility)
    };

    // -- Phase 2 (outside the lock): decide + collect reports --
    let planned = crate::commands::channel_scan::plan(targets, &policy, true);
    let scanned = planned.len();

    // Source files to retry (deduped): not "nothing to do" but "could not be read this time".
    let mut pending_files: Vec<String> = Vec::new();
    let mut entries: Vec<models::FakeStereoScanEntry> = Vec::with_capacity(scanned);
    for item in &planned {
        if item.outcome.is_pending() {
            if let Some(path) = item.target.source_path.as_ref() {
                if !pending_files.iter().any(|existing| existing == path) {
                    pending_files.push(path.clone());
                }
            }
        }
        let detail = item
            .detail
            .filter(|detail| detail.verdict == stereo_detect::ChannelVerdict::TrueStereo);
        entries.push(models::FakeStereoScanEntry {
            clip_id: item.target.clip_id.clone(),
            take_id: item.target.take_id.clone(),
            name: item.target.name.clone(),
            verdict: item.outcome.as_str().to_string(),
            applied_mode: None,
            violating_ratio: detail.map(|detail| detail.violating_ratio()),
            max_abs_diff: detail.map(|detail| detail.max_abs_diff),
        });
    }
    let pending = planned
        .iter()
        .filter(|item| item.outcome.is_pending())
        .count();
    // On `dry_run`: the number that "would be folded"; the real write-back path uses the actual
    // change count of phase 3.
    let will_convert = planned
        .iter()
        .filter(|item| item.resolution.changes_mode())
        .count();

    // Backfill `applied_mode` per item: "should fold" is not "changed this time" (the Take may
    // already be in the target mode and the write-back a no-op); reporting "applied" would mislead.
    let fill_applied = |entries: &mut [models::FakeStereoScanEntry],
                        applied: &[(String, String, i32)]| {
        for (clip_id, take_id, mode) in applied {
            if let Some(entry) = entries
                .iter_mut()
                .find(|entry| entry.clip_id == *clip_id && entry.take_id == *take_id)
            {
                entry.applied_mode = Some(*mode);
            }
        }
    };
    let payload_of = |entries: Vec<models::FakeStereoScanEntry>, converted: usize| {
        models::FakeStereoScanPayload {
            ok: true,
            scanned,
            converted,
            pending,
            entries,
            pending_files: if pending_files.is_empty() {
                None
            } else {
                Some(pending_files.clone())
            },
            eligibility: models::FakeStereoScanEligibility {
                project_clips: eligibility.project_clips,
                matched_clips: eligibility.matched_clips,
                takes_seen: eligibility.takes_seen,
                skipped_no_source: eligibility.skipped_no_source,
                skipped_user_seal: eligibility.skipped_user_seal,
                overrode_user_seal: eligibility.overrode_user_seal,
            },
        }
    };

    // `dry_run` ends here: report only, no timeline change (no undo step).
    if dry_run {
        return payload_of(entries, will_convert);
    }

    // -- Phase 3 (short lock): write back at once, one undo step for the whole batch --
    let stats = crate::commands::channel_scan::apply_planned(&state, &planned, None, true);
    let (converted_actual, applied) = match stats {
        Some(stats) => (stats.folded, stats.applied),
        None => (0, Vec::new()),
    };
    fill_applied(&mut entries, &applied);

    // An active take's mode change alters the conditioned analysis input: reschedule pitch
    // analysis (outside the lock). One lock yields both "which are active" and their root tracks.
    let root_tracks: std::collections::HashSet<String> = {
        let tl = state.timeline.lock_or_recover();
        applied
            .iter()
            .filter_map(|(clip_id, take_id, _)| {
                let clip = tl.clips.iter().find(|c| c.id == *clip_id)?;
                if clip.active_take_id.as_deref() != Some(take_id.as_str()) {
                    return None;
                }
                tl.resolve_root_track_id(&clip.track_id)
            })
            .collect()
    };
    for root in &root_tracks {
        pitch_analysis::maybe_schedule_pitch_orig(&state.timeline, root);
    }

    log::info!(
        "[scan_fake_stereo] scanned={scanned} converted={converted_actual} pending={pending}"
    );

    payload_of(entries, converted_actual)
}

pub(super) fn add_clip_take_from_media(
    state: State<'_, AppState>,
    clip_id: String,
    source_path: String,
    name: Option<String>,
    checkpoint: Option<bool>,
) -> models::TimelineStatePayload {
    // File probing happens outside the lock (same as import_audio_item): header decoding on slow
    // or network drives would block the global timeline lock and stall all commands and UI polling.
    let trimmed_path = source_path.trim().to_string();
    let info = if trimmed_path.is_empty() {
        None
    } else {
        audio_utils::try_read_audio_header_only(Path::new(&trimmed_path))
    };

    // Import channel-policy decision: also outside the lock (smart mode decodes audio).
    let channel_decision = channel_policy::precompute_decision(
        Some(Path::new(&trimmed_path)),
        info.as_ref().map(|i| i.channels),
        None,
        &config::channel_import_policy(),
    );

    let mut tl = state.timeline.lock_or_recover();
    let Some(_) = tl.clips.iter().find(|c| c.id == clip_id) else {
        drop(tl);
        return take_error_payload(&state, format!("clip not found: {clip_id}"));
    };
    // When the header cannot be read (missing / unsupported file), do not silently add a "dead
    // take": report via missing_files and abandon the add.
    let Some(info) = info else {
        drop(tl);
        return take_error_payload(
            &state,
            format!("unreadable or unsupported media: {trimmed_path}"),
        );
    };
    if checkpoint.unwrap_or(true) {
        state.checkpoint_timeline(&tl, crate::state::HistoryOp::TakeAddMedia);
    }

    let duration_sec = info.duration_sec;
    let duration_frames = info.total_frames;
    let source_sample_rate = info.sample_rate;
    let file_name = Path::new(&trimmed_path)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "Take".to_string());
    let mut take = crate::state::ClipTake {
        content_id: None,
        content_identity: None,
        id: crate::state::new_id("take"),
        name: name.filter(|n| !n.trim().is_empty()).unwrap_or(file_name),
        gain: 1.0,
        source_path: Some(trimmed_path),
        source_path_relative: None,
        duration_sec: Some(duration_sec),
        duration_frames: Some(duration_frames),
        source_sample_rate: Some(source_sample_rate),
        source_file_fingerprint: None,
        source_file_mtime: None,
        source_file_size: None,
        waveform_preview: Some(info.waveform_preview.clone()),
        pitch_range: Some(models::PitchRange {
            min: -24.0,
            max: 24.0,
        }),
        source_start_sec: 0.0,
        source_end_sec: duration_sec,
        playback_rate: 1.0,
        reversed: false,
        loop_enabled: config::loop_new_clips_default(),
        channel_mode: 0,
        source_channels: if info.channels > 0 {
            Some(info.channels)
        } else {
            None
        },
        channel_decision: None,
        midi_note_data: None,
        midi_fill_gaps: false,
        syllable_analysis: None,
        game_block_baseline: None,
        stretch_markers: Vec::new(),
        envelopes: None,

        midi_take: None,
    };
    channel_policy::apply_resolution(&mut take, channel_decision);
    if let Some(clip) = tl.clips.iter_mut().find(|c| c.id == clip_id) {
        clip.add_take(take);
    }
    invalidate_take_related_caches(&clip_id);
    state.audio_engine.update_timeline(tl.clone());
    let mut payload = state.timeline_payload(&tl);
    payload.project = Some(state.project_meta_payload());
    payload
}

pub(super) fn import_media_files_as_takes(
    state: State<'_, AppState>,
    paths: Vec<String>,
    track_id: Option<String>,
    start_sec: Option<f64>,
) -> models::TimelineStatePayload {
    // -- Phase 1 (outside the lock): all file probing / header decoding --
    // This IO can take hundreds of ms on slow or network drives and must never run under the
    // global timeline lock, the serialization point of all commands and UI polling.
    let mut takes = Vec::<crate::state::ClipTake>::new();
    let mut missing: Vec<String> = Vec::new();
    for path in paths {
        let trimmed = path.trim().to_string();
        if trimmed.is_empty() {
            continue;
        }
        let file_path = Path::new(&trimmed);
        if !file_path.exists() {
            missing.push(trimmed.clone());
            continue;
        }
        let Some(info) = audio_utils::try_read_audio_header_only(file_path) else {
            missing.push(trimmed.clone());
            continue;
        };
        let file_name = file_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "Take".to_string());
        let take = crate::state::ClipTake {
            content_id: None,
            content_identity: None,
            id: crate::state::new_id("take"),
            name: file_name.clone(),
            gain: 1.0,
            source_path: Some(trimmed.clone()),
            source_path_relative: None,
            duration_sec: Some(info.duration_sec),
            duration_frames: Some(info.total_frames),
            source_sample_rate: Some(info.sample_rate),
            source_file_fingerprint: None,
            source_file_mtime: None,
            source_file_size: None,
            waveform_preview: None,
            pitch_range: Some(models::PitchRange {
                min: -24.0,
                max: 24.0,
            }),
            source_start_sec: 0.0,
            source_end_sec: info.duration_sec,
            playback_rate: 1.0,
            reversed: false,
            loop_enabled: config::loop_new_clips_default(),
            channel_mode: 0,
            source_channels: if info.channels > 0 {
                Some(info.channels)
            } else {
                None
            },
            channel_decision: None,
            midi_note_data: None,
            midi_fill_gaps: false,
            syllable_analysis: None,
            game_block_baseline: None,
            stretch_markers: Vec::new(),
            envelopes: None,

            midi_take: None,
        };
        // Channel decisions are not made per item here (a file dropped several times would
        // multiply the decode volume while the user waits): see the grouped decision below.
        takes.push(take);
    }

    // -- Phase 1b (outside the lock, grouped by path): compute every take's channel landing at
    // once. Must be outside the lock like the header probing; grouping decodes each path once.
    if !takes.is_empty() {
        let policy = config::channel_import_policy();
        let requests: Vec<channel_policy::ScanRequest<'_>> = takes
            .iter()
            .map(|take| channel_policy::ScanRequest {
                source_path: take.source_path.as_deref().map(Path::new),
                source_channels: take.source_channels,
                region: None,
            })
            .collect();
        let decisions = channel_policy::precompute_decisions_grouped(&requests, &policy);
        for (take, decision) in takes.iter_mut().zip(decisions) {
            channel_policy::apply_resolution(take, decision);
        }
    }

    if takes.is_empty() {
        return take_error_payload_with_missing(
            &state,
            "no readable media file for takes".to_string(),
            missing,
        );
    }

    // -- Phase 2 (short lock): assemble --
    let mut tl = state.timeline.lock_or_recover();

    // Checkpoint before any change (incl. a possible new track): undo must revert everything this
    // import produced (clips + auto-created tracks).
    state.checkpoint_timeline(&tl, crate::state::HistoryOp::ImportMedia);

    let target_track_id = track_id
        .filter(|id| tl.tracks.iter().any(|t| t.id == *id))
        .or_else(|| tl.selected_track_id.clone())
        .or_else(|| tl.tracks.first().map(|t| t.id.clone()))
        .unwrap_or_else(|| tl.add_track(Some("Track".to_string()), None, None));
    // Newly imported takes need pitch analysis (like other import paths), scheduled outside the
    // lock; target_track_id is moved into the Clip later, so resolve the root track first.
    let root_for_pitch = tl.resolve_root_track_id(&target_track_id);
    let start = start_sec.unwrap_or(tl.playhead_sec).max(0.0);

    let length = takes
        .iter()
        .filter_map(|t| t.duration_sec)
        .fold(0.0f64, f64::max)
        .max(0.01);
    let active_take_id = Some(takes[0].id.clone());
    let clip_name = takes[0].name.clone();
    let clip_id = crate::state::new_id("clip");
    let mut clip = {
        let mut clip = crate::state::Clip::default();
        clip.set_content_id(None);
        clip.loop_period_sec = None;
        clip.id = clip_id.clone();
        clip.takes = takes;
        clip.active_take_id = active_take_id;
        clip.group_id = None;
        clip.track_id = target_track_id;
        clip.name = clip_name;
        clip.start_sec = start;
        clip.length_sec = length;
        clip.color = "#4fc3f7".to_string();
        clip.set_source_path(None);
        clip.set_source_path_relative(None);
        clip.set_duration_sec(None);
        clip.set_duration_frames(None);
        clip.set_source_sample_rate(None);
        clip.set_source_file_mtime(None);
        clip.set_source_file_size(None);
        clip.set_source_file_fingerprint(None);
        clip.set_waveform_preview(None);
        clip.set_pitch_range(None);
        clip.set_gain(1.0);
        clip.clip_gain = 1.0;
        clip.muted = false;
        clip.set_source_start_sec(0.0);
        clip.set_source_end_sec(length);
        clip.set_playback_rate(1.0);
        clip.clip_playback_rate = 1.0;
        clip.set_reversed(false);
        clip.set_channel_mode(0);
        clip.set_source_channels(None);
        clip.set_loop_enabled(config::loop_new_clips_default());
        clip.snap_offset_sec = 0.0;
        clip.fade_in_sec = 0.0;
        clip.fade_out_sec = 0.0;
        clip.fade_in_shape = 1.0;
        clip.fade_out_shape = 1.0;
        clip.fade_in_dir = 0.0;
        clip.fade_out_dir = 0.0;
        clip.fade_in_s = 0.0;
        clip.fade_out_s = 0.0;
        clip.fade_in_curve = String::new();
        clip.fade_out_curve = String::new();
        clip.auto_fade_in_sec = 0.0;
        clip.auto_fade_out_sec = 0.0;
        clip.extra_curves = None;
        clip.extra_params = None;
        clip.formant_morph = None;
        clip.set_midi_note_data(None);
        clip.set_midi_fill_gaps(false);
        clip
    };
    clip.normalize_takes();
    crate::state::TimelineState::populate_clip_file_metadata(&mut clip);
    tl.clips.push(clip);
    tl.ensure_project_end_sec(start + length);
    tl.selected_clip_id = Some(clip_id.clone());
    tl.playhead_sec = start;
    state.audio_engine.update_timeline(tl.clone());
    let mut payload = state.timeline_payload(&tl);
    payload.project = Some(state.project_meta_payload());
    payload.missing_files = if missing.is_empty() {
        None
    } else {
        Some(missing)
    };
    drop(tl);
    if let Some(root) = root_for_pitch {
        pitch_analysis::maybe_schedule_pitch_orig(&state.timeline, &root);
    }
    payload
}

pub(super) fn duplicate_clips_bulk(
    state: State<'_, AppState>,
    payload: crate::state::DuplicateClipsBulkPayload,
) -> models::TimelineStatePayload {
    let mut tl = state.timeline.lock_or_recover();
    state.checkpoint_timeline(&tl, crate::state::HistoryOp::DuplicateClips);
    let created_clip_ids = tl.duplicate_clips_bulk(&payload);
    state.audio_engine.update_timeline(tl.clone());
    let mut timeline_payload = state.timeline_payload(&tl);
    timeline_payload.created_clip_ids = Some(created_clip_ids);
    timeline_payload.project = Some(state.project_meta_payload());
    timeline_payload
}

pub(super) fn replace_clip_source(
    state: State<'_, AppState>,
    clip_ids: Vec<String>,
    new_source_path: String,
    replace_same_source: Option<bool>,
) -> models::TimelineStatePayload {
    let mut tl = state.timeline.lock_or_recover();
    state.checkpoint_timeline(&tl, crate::state::HistoryOp::ReplaceClipSource);

    // Collect the old source paths of the replaced clips
    let old_paths: Vec<String> = tl
        .clips
        .iter()
        .filter(|c| clip_ids.contains(&c.id) && c.source_path().is_some())
        .map(|c| c.source_path().clone().unwrap())
        .collect();

    // Key: send the cache-invalidation commands to the engine BEFORE update_timeline. The engine
    // processes in FIFO order, so decode/stretch caches are cleared before build_snapshot and the
    // snapshot never uses decoded data of the old file.
    state.audio_engine.evict_source_path(&new_source_path);
    for old_path in &old_paths {
        if old_path != &new_source_path {
            state.audio_engine.evict_source_path(old_path);
        }
    }

    tl.replace_clip_sources(
        &clip_ids,
        &new_source_path,
        replace_same_source.unwrap_or(false),
    );
    state.audio_engine.update_timeline(tl.clone());

    // Invalidate the in-memory waveform peak cache: the new path and all old paths
    state.invalidate_waveform_cache_for_path(&new_source_path);
    for old_path in &old_paths {
        if old_path != &new_source_path {
            state.invalidate_waveform_cache_for_path(old_path);
        }
    }

    let mut payload = state.timeline_payload(&tl);
    payload.project = Some(state.project_meta_payload());
    // After relinking, the Take verdict records were voided in `replace_clip_sources` (old
    // conclusions belong to the old file / channel count). Request the scan only AFTER the lock is
    // released: the decision decodes audio and that lock serializes all commands and UI polling.
    drop(tl);
    if let Some(handle) = state.app_handle.get() {
        crate::commands::channel_scan::request_channel_scan(handle);
    }
    payload
}

/// Checks whether any imported media source file was modified or deleted externally. The
/// frontend calls it when the window regains focus so the user can be prompted.
///
/// Two phases: clone only the metadata list to check under the lock; existence / metadata /
/// fingerprint disk IO all runs outside it (slow on network drives or cold caches).
pub(super) fn check_source_files_changed(
    state: State<'_, AppState>,
) -> models::CheckSourceFilesChangedPayload {
    let items = {
        let tl = state.timeline.lock_or_recover();
        tl.source_file_check_list()
    };
    crate::state::TimelineState::evaluate_source_file_changes(&items)
}

const MAX_SOURCE_MATCH_CANDIDATES_PER_CLIP: usize = 200;

/// Lower-case extension of a path (without the dot).
fn path_extension_key(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
}

fn collect_source_file_match_candidates(
    dir: &Path,
    targets_by_name: &HashMap<std::ffi::OsString, Vec<(String, Option<u64>)>>,
    targets_by_extension: &HashMap<String, Vec<(String, Option<u64>)>>,
    mode: models::SearchSourceFileMode,
    out: &mut HashMap<String, Vec<models::SourceFileMatchCandidatePayload>>,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };

    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if file_type.is_dir() {
            collect_source_file_match_candidates(
                &path,
                targets_by_name,
                targets_by_extension,
                mode,
                out,
            );
            continue;
        }
        if !file_type.is_file() {
            continue;
        }

        let expected_targets = match mode {
            models::SearchSourceFileMode::ByFileName => {
                let Some(file_name) = path.file_name() else {
                    continue;
                };
                let Some(targets) = targets_by_name.get(file_name) else {
                    continue;
                };
                targets
            }
            models::SearchSourceFileMode::ByExtensionHash => {
                let Some(ext) = path_extension_key(&path) else {
                    continue;
                };
                let Some(targets) = targets_by_extension.get(&ext) else {
                    continue;
                };
                targets
            }
        };

        // Fingerprint each file once; the hash logic is identical to the "recapture missing media"
        // detection.
        let actual_fingerprint = audio_utils::compute_file_fingerprint(&path);
        let candidate_path = path.display().to_string();

        for (clip_id, expected_fingerprint) in expected_targets {
            let candidates = out.entry(clip_id.clone()).or_default();

            match mode {
                models::SearchSourceFileMode::ByFileName => {
                    if candidates.len() >= MAX_SOURCE_MATCH_CANDIDATES_PER_CLIP {
                        continue;
                    }
                    let exact_hash = match (expected_fingerprint, actual_fingerprint) {
                        (Some(expected), Some(actual)) => *expected == actual,
                        _ => false,
                    };
                    candidates.push(models::SourceFileMatchCandidatePayload {
                        path: candidate_path.clone(),
                        exact_hash,
                    });
                }
                models::SearchSourceFileMode::ByExtensionHash => {
                    // Extension + hash mode only shows candidates with an identical fingerprint.
                    let exact_hash = match (expected_fingerprint, actual_fingerprint) {
                        (Some(expected), Some(actual)) => *expected == actual,
                        _ => false,
                    };
                    if !exact_hash {
                        continue;
                    }
                    if candidates.len() >= MAX_SOURCE_MATCH_CANDIDATES_PER_CLIP {
                        continue;
                    }
                    candidates.push(models::SourceFileMatchCandidatePayload {
                        path: candidate_path.clone(),
                        exact_hash: true,
                    });
                }
            }
        }
    }
}

/// Searches the given folder and its subfolders for candidate source files.
///
/// - `ByFileName`: match each candidate by the source's full file name and compute the fingerprint
///   with the same `compute_file_fingerprint` as the "recapture missing media" detection;
///   identical-hash candidates are marked `exact_hash = true` and sorted first.
/// - `ByExtensionHash`: walk all candidates with the source's extension and fingerprint each; only
///   candidates whose fingerprint equals the clip's recorded one are shown (slower; for renamed
///   files with unchanged content).
///
/// Folder walking and fingerprinting run in a blocking task so the IPC thread is not blocked.
pub(super) async fn search_source_file_replacements(
    state: State<'_, AppState>,
    folder_path: String,
    clip_ids: Vec<String>,
    search_mode: models::SearchSourceFileMode,
) -> Result<models::SearchSourceFileMatchesPayload, String> {
    let mut targets_by_name: HashMap<std::ffi::OsString, Vec<(String, Option<u64>)>>;
    let mut targets_by_extension: HashMap<String, Vec<(String, Option<u64>)>>;
    {
        let tl = state.timeline.lock_or_recover();
        targets_by_name = HashMap::new();
        targets_by_extension = HashMap::new();
        for clip_id in clip_ids {
            let Some(clip) = tl.clips.iter().find(|clip| clip.id == clip_id) else {
                continue;
            };
            let Some(source_path) = clip
                .source_path()
                .as_deref()
                .map(str::trim)
                .filter(|path| !path.is_empty())
            else {
                continue;
            };
            let source_path = Path::new(source_path);
            if let Some(file_name) = source_path.file_name() {
                targets_by_name
                    .entry(file_name.to_os_string())
                    .or_default()
                    .push((clip_id.clone(), clip.source_file_fingerprint()));
            }
            if let Some(ext) = path_extension_key(source_path) {
                targets_by_extension
                    .entry(ext)
                    .or_default()
                    .push((clip_id.clone(), clip.source_file_fingerprint()));
            }
        }
    }

    let folder_path = folder_path.trim().to_string();
    tauri::async_runtime::spawn_blocking(move || {
        let mut matches: HashMap<String, Vec<models::SourceFileMatchCandidatePayload>> =
            targets_by_name
                .values()
                .flatten()
                .chain(targets_by_extension.values().flatten())
                .map(|(clip_id, _)| (clip_id.clone(), Vec::new()))
                .collect();
        let root = Path::new(&folder_path);
        if root.is_dir() {
            collect_source_file_match_candidates(
                root,
                &targets_by_name,
                &targets_by_extension,
                search_mode,
                &mut matches,
            );
        }
        for candidates in matches.values_mut() {
            candidates.sort_by(|left, right| {
                right
                    .exact_hash
                    .cmp(&left.exact_hash)
                    .then_with(|| left.path.cmp(&right.path))
            });
        }
        models::SearchSourceFileMatchesPayload { matches }
    })
    .await
    .map_err(|error| format!("Failed to join source match search task: {error}"))
}

pub(super) fn split_clip(
    state: State<'_, AppState>,
    clip_id: String,
    split_sec: f64,
) -> models::TimelineStatePayload {
    let mut tl = state.timeline.lock_or_recover();
    // Decide BEFORE checkpointing: splitting at (or outside) a clip boundary changes nothing, and
    // a checkpoint first would push an empty undo step per press. The test has a single source:
    // `TimelineState::can_split_at` (shares the 1e-6 edge convention with the frontend
    // `splitTargets.ts`).
    if !tl.can_split_at(&clip_id, split_sec) {
        let mut payload = state.timeline_payload(&tl);
        payload.project = Some(state.project_meta_payload());
        return payload;
    }
    state.checkpoint_timeline(&tl, crate::state::HistoryOp::SplitClip);
    let root_track_id = tl
        .clips
        .iter()
        .find(|c| c.id == clip_id)
        .map(|c| c.track_id.clone())
        .and_then(|tid| tl.resolve_root_track_id(&tid));
    let options = split_transition_options(&state);
    // DAW convention: select the right part after a split (the left keeps the original clip id,
    // the right is a new clip). The backend owns the single selection; multi-select fine-tuning
    // is done by the frontend on fulfilled.
    let right_id = tl.split_clip_with_transition(&clip_id, split_sec, &options);
    if let Some(right_id) = &right_id {
        tl.selected_clip_id = Some(right_id.clone());
    }
    state.audio_engine.update_timeline(tl.clone());
    let mut payload = state.timeline_payload(&tl);
    if let Some(right_id) = &right_id {
        payload.created_clip_ids = Some(vec![right_id.clone()]);
    }
    payload.project = Some(state.project_meta_payload());
    drop(tl);
    if let Some(root_id) = root_track_id {
        pitch_analysis::maybe_schedule_pitch_orig(&state.timeline, &root_id);
    }
    payload
}

pub(super) fn split_clips_at(
    state: State<'_, AppState>,
    clip_ids: Vec<String>,
    split_sec: f64,
) -> models::TimelineStatePayload {
    let mut tl = state.timeline.lock_or_recover();
    // Decide BEFORE checkpointing, as in `split_clip`: if no target can be split return the current
    // snapshot with no undo step. In a multi-select split a single splittable target is enough to
    // checkpoint.
    let eligible: Vec<String> = clip_ids
        .iter()
        .filter(|cid| tl.can_split_at(cid, split_sec))
        .cloned()
        .collect();
    if eligible.is_empty() {
        let mut payload = state.timeline_payload(&tl);
        payload.project = Some(state.project_meta_payload());
        return payload;
    }
    state.checkpoint_timeline(&tl, crate::state::HistoryOp::SplitClip);
    let root_ids: Vec<String> = eligible
        .iter()
        .filter_map(|cid| tl.clips.iter().find(|c| c.id == *cid))
        .map(|c| c.track_id.clone())
        .filter_map(|tid| tl.resolve_root_track_id(&tid))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let options = split_transition_options(&state);
    let before_ids: HashSet<String> = tl.clips.iter().map(|c| c.id.clone()).collect();
    tl.split_clips_at_with_transition(&eligible, split_sec, &options);
    // Collect the new right parts in creation order (splits run in input order, so it matches).
    let right_ids: Vec<String> = tl
        .clips
        .iter()
        .map(|c| c.id.clone())
        .filter(|id| !before_ids.contains(id))
        .collect();
    if let Some(first_right) = right_ids.first() {
        // DAW convention: select the right part after a split; multi-select tuning is done by the
        // frontend on fulfilled.
        tl.selected_clip_id = Some(first_right.clone());
    }
    state.audio_engine.update_timeline(tl.clone());
    let mut payload = state.timeline_payload(&tl);
    if !right_ids.is_empty() {
        payload.created_clip_ids = Some(right_ids);
    }
    payload.project = Some(state.project_meta_payload());
    drop(tl);
    for root_id in root_ids {
        pitch_analysis::maybe_schedule_pitch_orig(&state.timeline, &root_id);
    }
    payload
}

/// Close Gaps: shifts all Clips on `track_id` after `from_sec` (the right-click position) left to
/// close the gaps between them.
///
/// Shares the `move_clips` primitive with ripple editing; whether param lines follow the Clips
/// reads the global "lock param lines" setting (`ripple_settings`, same as the drag-move
/// `moveLinkedParams`). The shift is computed entirely in the backend (the frontend sends track +
/// time), which keeps it atomic.
pub(super) fn close_track_gaps(
    state: State<'_, AppState>,
    track_id: String,
    from_sec: f64,
) -> models::TimelineStatePayload {
    let mut tl = state.timeline.lock_or_recover();
    let moves = tl.close_track_gaps_moves(&track_id, from_sec);
    if moves.is_empty() {
        // Nothing to move: no undo checkpoint, return the current snapshot.
        let mut payload = state.timeline_payload(&tl);
        payload.project = Some(state.project_meta_payload());
        return payload;
    }
    state.checkpoint_timeline(&tl, crate::state::HistoryOp::CloseGaps);
    let (_, link) = ripple_settings(&state);
    tl.move_clips(&moves, link);
    let root_id = tl.resolve_root_track_id(&track_id);
    state.audio_engine.update_timeline(tl.clone());
    let mut payload = state.timeline_payload(&tl);
    payload.project = Some(state.project_meta_payload());
    drop(tl);
    if let Some(root_id) = root_id {
        pitch_analysis::maybe_schedule_pitch_orig(&state.timeline, &root_id);
    }
    payload
}

/// Reads the ripple-edit (auto-follow) mode and the "param lines move with the clips" setting.
///
/// Returns `(mode, whether param lines move)`. The follow switch reads the global "lock param
/// lines" setting, matching the frontend's drag-move `moveLinkedParams`.
///
/// Goes through the AppState in-process cache: this runs on every drag tick while the timeline
/// lock is held, and reading the disk would do slow IO under the global lock.
fn ripple_settings(state: &AppState) -> (crate::state::RippleMode, bool) {
    let settings = state.ui_settings_snapshot();
    // Switch and direction are two axes: when off, any direction maps to Off. `ripple_enabled` is
    // always `Some` after normalize; `unwrap_or(false)` only covers un-normalized callers (better
    // no ripple than accidentally shifting a whole track on a half-read config).
    let mode = if settings.ripple_enabled.unwrap_or(false) {
        crate::state::RippleMode::from_persisted(&settings.ripple_mode)
    } else {
        crate::state::RippleMode::Off
    };
    (mode, settings.lock_param_lines)
}

fn split_transition_options(state: &State<'_, AppState>) -> SplitTransitionOptions {
    let settings = state.ui_settings_snapshot();

    let mode = if settings.split_transition_mode == "overlap" {
        SplitTransitionMode::ExtendOverlap
    } else {
        SplitTransitionMode::FadeOnly
    };

    SplitTransitionOptions {
        enabled: settings.split_transition_enabled,
        mode,
        duration_unit: if settings.split_transition_duration_unit == "percent" {
            SplitTransitionDurationUnit::Percent
        } else {
            SplitTransitionDurationUnit::Seconds
        },
        duration_sec: settings.split_transition_duration_sec,
        duration_percent: settings.split_transition_duration_percent,
        // "keep" (default) = keep the original Clip's fade curve type after a split, unchanged;
        // anything else is a new REAPER preset id (normalize migrated old named curves).
        curve: if settings.split_transition_curve == "keep" {
            None
        } else {
            Some(settings.split_transition_curve.clone())
        },
        overlap_fades: settings.auto_crossfade
            || settings.split_transition_overlap_crossfade == "always",
    }
}

pub(super) fn glue_clips(
    state: State<'_, AppState>,
    clip_ids: Vec<String>,
) -> models::TimelineStatePayload {
    let mut tl = state.timeline.lock_or_recover();
    // Decide BEFORE checkpointing: with fewer than two pieces `glue_clips` does nothing, but the
    // checkpoint would already have left an empty history step.
    let glueable = {
        let live = clip_ids
            .iter()
            .filter(|id| tl.clips.iter().any(|c| c.id == **id))
            .count();
        live >= 2
    };
    if !glueable {
        let mut payload = state.timeline_payload(&tl);
        payload.project = Some(state.project_meta_payload());
        return payload;
    }
    state.checkpoint_timeline(&tl, crate::state::HistoryOp::GlueClip);
    // Collect root track IDs before gluing
    let root_ids: Vec<String> = clip_ids
        .iter()
        .filter_map(|clip_id| {
            tl.clips
                .iter()
                .find(|c| c.id == *clip_id)
                .map(|c| c.track_id.clone())
                .and_then(|tid| tl.resolve_root_track_id(&tid))
        })
        .collect::<std::collections::HashSet<_>>()
        .into_iter()
        .collect();
    // Known debt: glue_clips / convert_clips_to_pitch_reference run a whole offline mix / pitch
    // analysis under the global timeline lock, blocking all commands and UI polling for seconds on
    // long selections. The fix is the two-phase pattern of import_media_files_as_takes (clone the
    // sub-timeline under the lock, render outside, short lock to write back), a structural
    // refactor not done here.
    hifishifter_kernel::editor::glue::glue_clips(&mut tl, &clip_ids);
    state.audio_engine.update_timeline(tl.clone());
    let mut payload = state.timeline_payload(&tl);
    payload.project = Some(state.project_meta_payload());
    drop(tl);
    for root_id in root_ids {
        pitch_analysis::maybe_schedule_pitch_orig(&state.timeline, &root_id);
    }
    payload
}

pub(super) fn convert_clips_to_pitch_reference(
    state: State<'_, AppState>,
    clip_ids: Vec<String>,
) -> models::TimelineStatePayload {
    let mut tl = state.timeline.lock_or_recover();
    state.checkpoint_timeline(&tl, crate::state::HistoryOp::PitchReference);
    // Collect root track IDs for the later pitch-analysis scheduling
    let root_ids: Vec<String> = clip_ids
        .iter()
        .filter_map(|clip_id| {
            tl.clips
                .iter()
                .find(|c| c.id == *clip_id)
                .map(|c| c.track_id.clone())
                .and_then(|tid| tl.resolve_root_track_id(&tid))
        })
        .collect::<std::collections::HashSet<_>>()
        .into_iter()
        .collect();
    pitch_reference::convert_clips_to_pitch_reference(&mut tl, &clip_ids);
    state.audio_engine.update_timeline(tl.clone());
    let mut payload = state.timeline_payload(&tl);
    payload.project = Some(state.project_meta_payload());
    drop(tl);
    for root_id in root_ids {
        pitch_analysis::maybe_schedule_pitch_orig(&state.timeline, &root_id);
    }
    payload
}

pub(super) fn update_pitch_reference(
    state: State<'_, AppState>,
    clip_ids: Vec<String>,
) -> models::TimelineStatePayload {
    let mut tl = state.timeline.lock_or_recover();
    state.checkpoint_timeline(&tl, crate::state::HistoryOp::PitchReference);
    // Collect root track IDs for the later pitch-analysis scheduling
    let root_ids: Vec<String> = clip_ids
        .iter()
        .filter_map(|clip_id| {
            tl.clips
                .iter()
                .find(|c| c.id == *clip_id)
                .map(|c| c.track_id.clone())
                .and_then(|tid| tl.resolve_root_track_id(&tid))
        })
        .collect::<std::collections::HashSet<_>>()
        .into_iter()
        .collect();
    tl.update_pitch_reference_from_track_params(&clip_ids);
    state.audio_engine.update_timeline(tl.clone());
    let mut payload = state.timeline_payload(&tl);
    payload.project = Some(state.project_meta_payload());
    drop(tl);
    for root_id in root_ids {
        pitch_analysis::maybe_schedule_pitch_orig(&state.timeline, &root_id);
    }
    payload
}

pub(super) fn select_clip(
    state: State<'_, AppState>,
    clip_id: Option<String>,
) -> models::TimelineStatePayload {
    let mut tl = state.timeline.lock_or_recover();
    tl.select_clip(clip_id);
    let mut payload = state.timeline_payload(&tl);
    payload.project = Some(state.project_meta_payload());
    payload
}

pub(super) fn get_track_summary(
    state: State<'_, AppState>,
    track_id: Option<String>,
) -> serde_json::Value {
    // Minimal placeholder summary; waveform is empty until audio pipeline is migrated.
    let tl = state.timeline.lock_or_recover();
    let tid = track_id
        .or_else(|| tl.selected_track_id.clone())
        .or_else(|| tl.tracks.first().map(|t| t.id.clone()))
        .unwrap_or_default();

    let clip_count = tl.clips.iter().filter(|c| c.track_id == tid).count();

    serde_json::json!({
        "ok": true,
        "track_id": tid,
        "clip_count": clip_count,
        "waveform_preview": [],
        "pitch_range": {"min": -24, "max": 24}
    })
}

/// Sets the project Tempo Map (None = clear).
///
/// The only editing entry for the Tempo Map. Normalizes the change points (sort, clamp, ensure a
/// 0 point); a no-op when the result equals the current map (no undo step, engine update or
/// cache invalidation); syncs the project base BPM / beats per bar from the 0 point. Only an
/// effective scale change invalidates render caches and starts a background pre-render;
/// tempo / time-signature changes do not re-render.
pub(super) fn set_timeline_tempo_map(
    state: State<'_, AppState>,
    tempo_map: Option<Vec<models::TempoPointPayload>>,
) -> models::TimelineStatePayload {
    let mut tl = state.timeline.lock_or_recover();
    let had_map = tl.tempo_map.is_some();

    // Compare the "effective scale" signature (only a scale change invalidates render caches;
    // creating/clearing a Tempo Map with only the project base point does not re-render).
    let scale_signature_before = tl.render_scale_signature();

    // Apply the payload and normalization to a candidate copy first, for the idempotent
    // comparison (no undo snapshot, real state untouched).
    let mut incoming = tl.clone();
    incoming.tempo_map = tempo_map.map(|points| {
        points
            .into_iter()
            .map(|p| crate::state::TempoPointData {
                id: p.id,
                position_sec: p.position_sec,
                bpm: p.bpm,
                numerator: p.numerator,
                denominator: p.denominator,
                scale: p.scale.map(|s| crate::state::TempoScaleData {
                    key: s.key,
                    name: s.name,
                    notes: s.notes,
                }),
            })
            .collect()
    });
    incoming.normalize_tempo_map();

    // First creation of a Tempo Map: the initial point is the project base record; materialize the
    // project scale if empty.
    if !had_map {
        if let Some(points) = incoming.tempo_map.as_mut() {
            if let Some(first) = points.first_mut() {
                if first.scale.is_none() {
                    let p = state.project.lock_or_recover();
                    first.scale = Some(crate::state::tempo_scale_data_from_project(&p));
                }
            }
        }
    }

    // Idempotent commit: no undo snapshot when the content equals the current one (typical: an
    // inline edit / dialog confirm without changes); an unconditional checkpoint would make one
    // edit two undo steps.
    if incoming.tempo_map == tl.tempo_map {
        let mut payload = state.timeline_payload(&tl);
        payload.project = Some(state.project_meta_payload());
        return payload;
    }

    state.checkpoint_timeline(&tl, crate::state::HistoryOp::EditTempo);
    *tl = incoming;

    // Sync project base BPM / time signature / scale (equal to the 0 point; the initial point is
    // the project base record). The scale write-back updates tl.project_scale_notes, so the engine
    // snapshot must be taken AFTER it.
    {
        let mut p = state.project.lock_or_recover();
        state.sync_project_record_from_tempo_map(&mut tl, &mut p);
    }

    let scale_signature_after = tl.render_scale_signature();

    state.audio_engine.update_timeline(tl.clone());

    let scale_changed = scale_signature_before != scale_signature_after;
    if scale_changed {
        for clip in &tl.clips {
            synth_clip_cache::invalidate_clip_all_caches(&clip.id);
        }
    }

    let mut payload = state.timeline_payload(&tl);
    payload.project = Some(state.project_meta_payload());

    // Release the timeline lock BEFORE triggering the background pre-render:
    // `request_background_render` -> `start_background_render` locks `state.timeline` again (it
    // clones the timeline to collect clips). A std Mutex is not reentrant, so holding `tl` here
    // self-deadlocks the command thread and hangs the app (always, with background pre-render on).
    drop(tl);

    // A Tempo Map change (BPM / time signature) alters the metronome click table: rebuild it.
    crate::commands::playback::refresh_metronome_schedule(&state);

    if scale_changed {
        if let Some(handle) = state.app_handle.get() {
            crate::commands::playback::request_background_render(handle);
        }
    }

    payload
}

#[cfg(test)]
mod tests {
    use super::import_file_extension;

    /// Invariant: a drag-drop import never lands as a double-click-to-run file.
    ///
    /// It guards the chain: the renderer gives `file_name`, we write into the path-predictable
    /// `imported_media/`, another command can open it with the system default program.
    #[test]
    fn dropped_imports_never_land_with_an_executable_extension() {
        assert_eq!(import_file_extension("song.wav"), "wav");
        assert_eq!(import_file_extension("SONG.MP3"), "mp3");
        assert_eq!(import_file_extension("track.flac"), "flac");
        // Dangerous extensions are always downgraded.
        for name in ["evil.bat", "evil.EXE", "evil.lnk", "evil.ps1", "evil.hta"] {
            assert_eq!(import_file_extension(name), "bin", "{name}");
        }
        // Only the last segment of a double extension counts: `evil.wav.exe` is still executable.
        assert_eq!(import_file_extension("evil.wav.exe"), "bin");
        // No extension / illegal characters must not be written as is.
        assert_eq!(import_file_extension("noext"), "bin");
        assert_eq!(import_file_extension("a.b:c"), "bc");
    }

    /// Hard constraint: `checkpoint:false` must merge into an unsealed step.
    ///
    /// Without such a step the change could never be undone, so `set_clips_state_bulk` must reject
    /// rather than silently edit the timeline. This guard turns the timing hole of a "second
    /// checkpoint:false write-back" into an immediately visible error (WP-3).
    #[test]
    fn checkpoint_false_without_an_open_step_is_rejected() {
        use super::set_clips_state_bulk;
        use crate::state::{AppState, BulkClipStatePatch, ClipStatePatch};

        let state = AppState::default();
        let clip_id = {
            let mut tl = state.timeline.lock().unwrap();
            let track_id = tl.tracks[0].id.clone();
            tl.add_clip(
                Some(track_id),
                None,
                Some(0.0),
                Some(1.0),
                None,
                Default::default(),
            )
        };
        let updates = || {
            vec![BulkClipStatePatch {
                clip_id: clip_id.clone(),
                patch: ClipStatePatch {
                    fade_in_sec: Some(0.25),
                    ..Default::default()
                },
            }]
        };
        let fade_in = |state: &AppState| {
            state
                .timeline
                .lock()
                .unwrap()
                .clips
                .iter()
                .find(|c| c.id == clip_id)
                .unwrap()
                .fade_in_sec
        };

        // No checkpoint yet means no step to merge into: reject and leave the timeline untouched.
        let rejected = set_clips_state_bulk(&state, updates(), Some(false), None);
        assert!(!rejected.ok);
        assert_eq!(
            rejected.missing_files,
            Some(vec!["checkpoint:false without an open step".to_string()])
        );
        assert_eq!(fade_in(&state), 0.0, "被拒绝的写入不得改到时间线");

        // checkpoint:true opens a step; only then is checkpoint:false a legal merge.
        assert!(set_clips_state_bulk(&state, updates(), Some(true), None).ok);
        assert_eq!(fade_in(&state), 0.25);
        let merged = set_clips_state_bulk(&state, updates(), Some(false), None);
        assert!(merged.ok);

        // One undo returns to before the checkpoint (0.0): proves the false write merged into the
        // same step instead of secretly opening its own.
        let undo = state.undo_timeline();
        assert!(undo.ok);
        assert_eq!(fade_in(&state), 0.0);
        assert_eq!(state.history_position(), 0);
    }
}
