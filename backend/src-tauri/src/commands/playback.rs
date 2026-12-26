// Playback / pre-render implementation behind the playback command facade.
//
// - `play_original`: foreground clip-level incremental pre-render plus real-time mixing;
// - `start_background_render` / `cancel_background_render` / `request_background_render`:
//   start, cancel and restart scheduling of the "background pre-render" pass;
// - `collect_clips_needing_render` and other render helpers (the clip render itself is
//   `hifishifter_kernel::clip_render::render_single_clip`).
//
// `commands.rs` is the only external entry; the scheduling state and the request side live in
// `crate::render_scheduler` (the engine talks to that, not to this file), which calls back into
// `start_background_render` here; `commands/project.rs` calls
// `cancel_background_render` on new/open project; the cancel-token abstraction is in
// `commands/render_cancel.rs` (foreground and background use isolated tokens).
// Design notes: docs/backend/src-tauri/commands/playback.md

use crate::state::AppState;
use hifishifter_kernel::clip_render::CLIP_RENDER_CANCELLED_ERR;
use hifishifter_kernel::render_key::{
    build_rendered_hash_input, rendered_hash_input_for_clip, resolve_render_material,
};
use hifishifter_kernel::sync::MutexExt;
use hifishifter_kernel::{
    clip_rendering_state, config, hnsep_onnx, pitch_analysis, render_cache, renderer,
    synth_clip_cache,
};
use hifishifter_kernel::{error_code::ErrorCode, models::PlaybackStatePayload};
use tauri::Emitter;
use tauri::Manager;
use tauri::State;

use super::common::{guard_json_command, PlaybackRenderingStateEvent};
use crate::render_scheduler::{
    self, bg_render_restart_request_is_stale, now_millis, RENDER_SCHEDULER,
};
#[cfg(test)]
use crate::render_scheduler::{
    render_request_debounce_remaining_ms, BG_RENDER_DEBOUNCE_MS, BG_RENDER_RESTART_QUIET_WINDOW_MS,
};

/// Fallback quiet window (ms) for load convergence (above the ~2.2 s gap between passes).
const RENDER_SUMMARY_SETTLE_MS: u64 = 3_000;

/// Whether a finished pass runs a follow-up round; requires real progress (else 100% CPU loop).
fn should_follow_up_render(skipped_not_ready: usize, render_success_count: u32) -> bool {
    skipped_not_ready > 0 && render_success_count > 0
}

/// Whether a clip's pitch analysis finished (else results must not enter RenderedClipCache).
fn is_clip_pitch_analysis_ready(
    timeline: &crate::state::TimelineState,
    clip: &crate::state::Clip,
) -> bool {
    // Stability guard: skip while the root's `pitch_orig` assembly has not converged (see
    // root_pitch_assembly_pending).
    let Some(clip_root) = timeline.resolve_root_track_id(&clip.track_id) else {
        return false;
    };
    let Some(entry) = timeline.params_by_root_track.get(&clip_root) else {
        return false;
    };
    pitch_analysis::cache::get_clip_pitch_midi_global(clip, entry.frame_period_ms.max(0.1))
        .is_some()
}

/// Whether this root's `pitch_orig` assembly has not converged (see the kernel helper).
fn root_pitch_assembly_pending(
    timeline: &crate::state::TimelineState,
    root_track_id: &str,
) -> bool {
    hifishifter_kernel::pitch_analysis::analysis::root_pitch_assembly_pending(
        timeline,
        root_track_id,
    )
}

/// Start-point estimate = the engine's absolute position; invalid values (NaN / negative) become 0.
fn resolve_play_start_sec(engine_position_sec: f64) -> f64 {
    if engine_position_sec.is_finite() {
        engine_position_sec.max(0.0)
    } else {
        0.0
    }
}

pub(super) fn play_original(state: State<'_, AppState>) -> serde_json::Value {
    guard_json_command("play_original", || {
        // start_sec is only an estimate; a still-playing file preview is blocked (design notes).
        let engine_position_sec = {
            let pb = state.audio_engine.snapshot_state();
            if pb.target.as_deref() == Some("original") {
                state.audio_engine.position_sec()
            } else {
                0.0
            }
        };
        let start_sec = resolve_play_start_sec(engine_position_sec);
        // Align the click table once before starting: the device may have changed sample rate.
        ensure_metronome_schedule_matches_output(&state);
        // Regular-path log point at Info level.
        log::info!("[play_original] called start_sec={start_sec} (engine position)");
        let mut timeline = match state.timeline.lock() {
            Ok(g) => g.clone(),
            Err(p) => p.into_inner().clone(),
        };
        let bpm = timeline.bpm;
        if !(bpm.is_finite() && bpm > 0.0) {
            return serde_json::json!({"ok": false, "error": "invalid bpm"});
        }

        // Render demand assessment (independent of the background pre-render switch).
        let clips_needing_render =
            collect_clips_needing_render(&timeline, state.audio_engine.sample_rate_hz());
        let need_prerender = !clips_needing_render.is_empty();
        let snapshot_has_pending = state.audio_engine.snapshot_has_pending_clips();
        log::warn!(
            "[play_original] clips_needing_render={} need_prerender={} snapshot_has_pending={}",
            clips_needing_render.len(),
            need_prerender,
            snapshot_has_pending
        );

        // Needs rendering but no pass running: start one on demand.
        if need_prerender
            && !RENDER_SCHEDULER
                .active
                .load(std::sync::atomic::Ordering::Relaxed)
        {
            if let Some(app) = state.app_handle.get() {
                render_scheduler::ensure_pass_running(app);
            }
        }

        // Idempotent: never restart the transport while already playing (repeated triggers would
        // keep seeking back to the anchor); only ensure render demand is covered.
        if state.audio_engine.is_playing()
            && state.audio_engine.snapshot_state().target.as_deref() == Some("original")
        {
            if need_prerender
                && !RENDER_SCHEDULER
                    .active
                    .load(std::sync::atomic::Ordering::Relaxed)
            {
                if let Some(app) = state.app_handle.get() {
                    render_scheduler::ensure_pass_running(app);
                }
            }
            return serde_json::json!({"ok": true, "playing": "original", "start_sec": start_sec, "noop": true});
        }

        // Register pad suppression BEFORE UpdateTimeline is queued (first snapshot honours it).
        synth_clip_cache::set_pad_suppressed_clips(
            clips_needing_render.iter().map(|info| info.clip.id.clone()),
        );
        // Projection only (position seen by save / snapshot reads); the worker decides the start.
        timeline.playhead_sec = start_sec;
        {
            let mut guard = state.timeline.lock_or_recover();
            guard.playhead_sec = start_sec;
        }
        // Order must be update, then play_from_current (new snapshot first, then set playing).
        state.audio_engine.update_timeline(timeline);
        state.audio_engine.play_from_current();
        serde_json::json!({"ok": true, "playing": "original", "start_sec": start_sec})
    })
}

// ─── clip-level pre-render helpers ─────────────────────────────────────────────

/// Information about one clip that needs pre-rendering.
struct ClipRenderInfo {
    clip: crate::state::Clip,
    cache_key: synth_clip_cache::RenderedClipCacheKey,
    sr: u32,
}

/// Miss attribution (high log verbosity only): a disk hit after excluding an input names the drift.
fn log_render_key_drift(
    timeline: &crate::state::TimelineState,
    clip: &crate::state::Clip,
    sr: u32,
) {
    use synth_clip_cache::{compute_rendered_clip_hash_excluding, HashExclusions};

    let scale_signature = timeline.render_scale_signature();
    let Some(input) = rendered_hash_input_for_clip(timeline, clip, sr, &scale_signature) else {
        return;
    };
    for (label, exclusions) in HashExclusions::DIAGNOSTIC_CANDIDATES {
        let variant = compute_rendered_clip_hash_excluding(&input, exclusions);
        if render_cache::contains_rendered(variant) {
            log::warn!(
                "[bg_render][cache] MISS attribution clip_id={} would_hit_if_excluded={} variant_hash={:#018x}",
                clip.id,
                label,
                variant
            );
        }
    }
}

/// Collect all clips of the timeline that need pre-rendering (only clips needing pitch edit).
fn collect_clips_needing_render(
    timeline: &crate::state::TimelineState,
    engine_sr: u32,
) -> Vec<ClipRenderInfo> {
    let debug = hifishifter_kernel::log_policy::probes_enabled();
    let mut out = Vec::new();
    let sr = if engine_sr > 0 { engine_sr } else { 44100 };

    if debug {
        log::warn!(
            "[collect_clips_needing_render] engine_sr={} effective_sr={} clips_count={}",
            engine_sr,
            sr,
            timeline.clips.len()
        );
    }
    // Prebuild an O(1) track lookup table to avoid inner O(N) linear scans.
    let tracks_by_id: std::collections::HashMap<&str, &crate::state::Track> =
        timeline.tracks.iter().map(|t| (t.id.as_str(), t)).collect();
    // The effective scale signature is constant during collection; compute once (walks the
    // tempo map).
    let scale_signature = timeline.render_scale_signature();

    for clip in &timeline.clips {
        let Some(material) =
            resolve_render_material(timeline, clip, |id| tracks_by_id.get(id).copied())
        else {
            continue;
        };
        let kind =
            crate::state::SynthPipelineKind::from_track_algo(&material.track.pitch_analysis_algo);
        let renderer_id = renderer::get_renderer(kind).id();

        // Render-parameter hash: same input definition as the render thread and snapshot fallback.
        let hash_input = build_rendered_hash_input(
            clip,
            material.entry,
            renderer_id,
            sr,
            None,
            material.track.compose_enabled,
            scale_signature.as_str(),
        );
        let param_hash = synth_clip_cache::compute_rendered_clip_hash(&hash_input);
        let cache_key = synth_clip_cache::RenderedClipCacheKey {
            clip_id: clip.id.clone(),
            param_hash,
        };

        if debug {
            log::warn!(
                "[collect_clips_needing_render] clip_id={} sr={} start_frame={} end_frame={} hash={:#018x}",
                clip.id, sr, hash_input.start_frame, hash_input.end_frame, param_hash
            );
        }

        out.push(ClipRenderInfo {
            clip: clip.clone(),
            cache_key,
            sr,
        });
    }
    out
}

/// No further work: the current key is registered AND its entry is cached; else re-render.
fn clip_work_is_complete(registered_hash: Option<u64>, current_hash: u64, cached: bool) -> bool {
    registered_hash == Some(current_hash) && cached
}

/// Clip ids that need no further work (pure; see [`clip_work_is_complete`]).
fn completed_clip_ids<'a>(
    clips: impl Iterator<Item = (&'a str, &'a synth_clip_cache::RenderedClipCacheKey)>,
    registered: &std::collections::HashSet<String>,
    is_cached: impl Fn(&synth_clip_cache::RenderedClipCacheKey) -> bool,
) -> std::collections::HashSet<String> {
    clips
        .filter(|(clip_id, key)| {
            clip_work_is_complete(
                registered.contains(*clip_id).then_some(key.param_hash),
                key.param_hash,
                is_cached(key),
            )
        })
        .map(|(clip_id, _)| clip_id.to_string())
        .collect()
}

/// Remove already **complete** clips from the render queue; returns the count removed.
fn retain_clips_needing_work(clips: &mut Vec<ClipRenderInfo>) -> usize {
    // WARNING: never nest the locks (render loop order: render cache, then registry).
    let registered: std::collections::HashSet<String> = {
        let pending = synth_clip_cache::global_pending_rendered_keys().lock_or_recover();
        clips
            .iter()
            .filter(|info| {
                pending
                    .get(&info.clip.id)
                    .map(|key| key.param_hash == info.cache_key.param_hash)
                    .unwrap_or(false)
            })
            .map(|info| info.clip.id.clone())
            .collect()
    };

    let cache = synth_clip_cache::global_rendered_clip_cache().lock_or_recover();
    let completed = completed_clip_ids(
        clips
            .iter()
            .map(|info| (info.clip.id.as_str(), &info.cache_key)),
        &registered,
        |key| cache.contains_key(key),
    );
    drop(cache);

    // A metadata-only edit can mark clips pending even when their exact
    // rendered key is still registered and resident. No worker will revisit
    // these skipped clips, so settle their pending status here.
    if !completed.is_empty() {
        use clip_rendering_state::{global_clip_rendering_state, ClipRenderingState};
        let mut states = global_clip_rendering_state().lock_or_recover();
        for id in &completed {
            if states.is_pending(id) {
                states.set_state(id, ClipRenderingState::Ready, 1.0, None);
            }
        }
    }
    let before = clips.len();
    clips.retain(|info| !completed.contains(&info.clip.id));
    before - clips.len()
}

pub(super) fn stop_audio(state: State<'_, AppState>) -> serde_json::Value {
    // DAW pause semantics: write the audible position back to timeline.playhead_sec only when one
    // exists (an idle stop must not write 0) and return it as stopped_at_sec; no undo checkpoint.
    let pb = state.audio_engine.snapshot_state();
    // `target` is required: the engine keeps the stop point, so position > 0 alone is stale.
    let audible_sec = if pb.is_playing || (pb.target.is_some() && pb.position_sec > 1e-9) {
        Some(pb.base_sec + pb.position_sec)
    } else {
        None
    };
    let mut stopped_at_sec: Option<f64> = None;
    if let Some(paused_sec) = audible_sec.filter(|sec| sec.is_finite() && *sec >= 0.0) {
        let mut tl = state.timeline.lock_or_recover();
        tl.playhead_sec = paused_sec;
        stopped_at_sec = Some(paused_sec);
    }
    state.audio_engine.stop();
    serde_json::json!({ "ok": true, "stopped_at_sec": stopped_at_sec })
}

pub(super) fn get_playback_state(state: State<'_, AppState>) -> PlaybackStatePayload {
    // A device switch may change the output rate: polling is the cheapest alignment point.
    ensure_metronome_schedule_matches_output(&state);
    let pb = state.audio_engine.snapshot_state();
    PlaybackStatePayload {
        ok: true,
        is_playing: pb.is_playing,
        waiting_for_render: pb.waiting_for_render,
        target: pb.target,
        base_sec: pb.base_sec,
        position_sec: pb.position_sec,
        duration_sec: pb.duration_sec,
    }
}

// ─── metronome ────────────────────────────────────────────────────────────────

use crate::audio_engine::metronome::{
    build_click_schedule, build_tempo_segments, grid_step_beats, MetronomeConfig, MetronomeMode,
    MetronomeSound,
};

/// Resolve the subdivision mode from UI settings (takes part in click-table expansion; the
/// engine RT side is unaware of it).
fn metronome_mode_from_settings(settings: &config::UiSettings) -> MetronomeMode {
    match settings.metronome_mode.as_str() {
        "beat" => MetronomeMode::Beat,
        "bar" => MetronomeMode::Bar,
        _ => MetronomeMode::Grid,
    }
}

/// Resolve the metronome config from UI settings (`UiSettings` is the single persistent source).
fn metronome_config_from_settings(settings: &config::UiSettings) -> MetronomeConfig {
    MetronomeConfig {
        enabled: settings.metronome_enabled,
        gain: settings.metronome_gain.clamp(0.0, 1.0) as f32,
        accent_enabled: settings.metronome_accent,
        sound: match settings.metronome_sound.as_str() {
            "woodblock" => MetronomeSound::Woodblock,
            "beep" => MetronomeSound::Beep,
            _ => MetronomeSound::Click,
        },
    }
}

/// Sync the metronome config from UI settings to the engine (no click-table rebuild).
pub(super) fn sync_metronome_config(state: &State<'_, AppState>) {
    let config = metronome_config_from_settings(&state.ui_settings_snapshot());
    state.audio_engine.set_metronome(config);
}

/// Rebuild the engine's metronome click table from the project, snap and UI settings. Grid mode
/// uses the **project** snap grid; `UiSettings.grid_size` is stale, do not use it.
/// The **output sample rate** of the latest click-table build.
static METRONOME_SCHEDULE_SR: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Rebuild the click table once if it does not match the output rate (cheap atomic compare).
pub(super) fn ensure_metronome_schedule_matches_output(state: &State<'_, AppState>) {
    let current = state.audio_engine.sample_rate_hz();
    let built = METRONOME_SCHEDULE_SR.load(std::sync::atomic::Ordering::Relaxed);
    if built == current {
        return;
    }
    refresh_metronome_schedule(state);
}

pub(super) fn refresh_metronome_schedule(state: &State<'_, AppState>) {
    let (bpm, tempo_map, project_sec) = {
        let tl = state.timeline.lock_or_recover();
        (tl.bpm, tl.tempo_map.clone(), tl.project_sec)
    };
    let (beats_per_bar, denominator, project_grid_size) = {
        let p = state.project.lock_or_recover();
        (
            p.beats_per_bar,
            p.time_signature_denominator,
            p.grid_size.clone(),
        )
    };
    let settings = state.ui_settings_snapshot();
    let horizon_sec = project_sec + 2.0;
    let segments = build_tempo_segments(
        bpm,
        tempo_map.as_deref(),
        beats_per_bar,
        denominator,
        horizon_sec,
    );
    let step = match metronome_mode_from_settings(&settings) {
        MetronomeMode::Grid => grid_step_beats(&project_grid_size).unwrap_or(1.0),
        MetronomeMode::Beat => 1.0,
        // 0 = bar starts only (see build_click_schedule).
        MetronomeMode::Bar => 0.0,
    };
    // Swing has the same source as the time ruler: odd cells of weak grid lines when enabled.
    let swing = if settings.timeline_snap.swing_enabled {
        settings.timeline_snap.swing_percent as f64
    } else {
        0.0
    };
    let clicks = build_click_schedule(
        &segments,
        step,
        state.audio_engine.sample_rate_hz(),
        horizon_sec,
        swing,
    );
    state
        .audio_engine
        .set_metronome_schedule(std::sync::Arc::new(clicks));
    METRONOME_SCHEDULE_SR.store(
        state.audio_engine.sample_rate_hz(),
        std::sync::atomic::Ordering::Relaxed,
    );
}

/// Set the metronome (persistence goes through the debounced `save_ui_settings`, never per call).
pub(super) fn set_metronome(
    state: State<'_, AppState>,
    enabled: bool,
    gain: f64,
    mode: String,
    accent: bool,
    sound: String,
) -> serde_json::Value {
    let mut settings = (*state.ui_settings_snapshot()).clone();
    settings.metronome_enabled = enabled;
    settings.metronome_gain = gain.clamp(0.0, 1.0);
    settings.metronome_mode = match mode.as_str() {
        "beat" => "beat".to_string(),
        "bar" => "bar".to_string(),
        _ => "grid".to_string(),
    };
    settings.metronome_accent = accent;
    settings.metronome_sound = match sound.as_str() {
        "woodblock" => "woodblock".to_string(),
        "beep" => "beep".to_string(),
        _ => "click".to_string(),
    };
    state.store_ui_settings_cache(&settings);
    sync_metronome_config(&state);
    refresh_metronome_schedule(&state);
    serde_json::json!({"ok": true})
}

// ─── background pre-render ─────────────────────────────────────────────────────

/// Background pre-render: start rendering right after an edit invalidates the cache.
pub(crate) fn start_background_render(app: tauri::AppHandle) -> serde_json::Value {
    use std::sync::atomic::Ordering;

    if RENDER_SCHEDULER.active.swap(true, Ordering::AcqRel) {
        log::warn!("[bg_render] already active, skipping");
        return serde_json::json!({"ok": true, "skipped": true, "reason": "already_active"});
    }
    RENDER_SCHEDULER.cancel.store(false, Ordering::Release);
    // Clear leftover restart requests so the new round is not immediately escalated to a cancel.
    RENDER_SCHEDULER
        .restart_needed
        .store(false, Ordering::Release);
    RENDER_SCHEDULER
        .restart_requested_at_ms
        .store(0, Ordering::Release);
    // Bump the generation on every start: old render threads' cleanup must not affect this round.
    RENDER_SCHEDULER.generation.fetch_add(1, Ordering::AcqRel);
    let render_generation = RENDER_SCHEDULER.generation.load(Ordering::Acquire);
    // Request sequence number for logs (see RENDER_SCHEDULER.request_seq).
    RENDER_SCHEDULER.request_seq.fetch_add(1, Ordering::AcqRel);

    // Panic isolation: RENDER_SCHEDULER.active must be reset on panic, or all later requests are skipped.
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        start_background_render_inner(app, render_generation)
    }));
    match result {
        Ok(value) => value,
        Err(payload) => {
            log::error!(
                "[bg_render] panic during render setup (payload={:?}); resetting active flag",
                payload
            );
            RENDER_SCHEDULER.active.store(false, Ordering::Release);
            RENDER_SCHEDULER.cancel.store(false, Ordering::Release);
            RENDER_SCHEDULER
                .pitch_pending
                .store(false, Ordering::Release);
            serde_json::json!({"ok": false, "error": ErrorCode::BgRenderSetupPanicked.code()})
        }
    }
}

fn start_background_render_inner(
    app: tauri::AppHandle,
    render_generation: u64,
) -> serde_json::Value {
    use std::sync::atomic::Ordering;

    // Clone app before getting state (state borrows from the clone),
    // so the original app can be moved into the thread.
    let app_clone = app.clone();
    let state = app_clone.state::<AppState>();
    let (timeline, render_timeline_version) = {
        let _stage = StageTimer::begin("bg_render.clone_timeline");
        let guard = match state.timeline.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let version = state.timeline_version.load(Ordering::Acquire);
        (guard.clone(), version)
    };

    let engine_sr = state.audio_engine.sample_rate_hz();
    let sr = if engine_sr > 0 { engine_sr } else { 44100 };

    let render_pass_id = RENDER_SCHEDULER.pass_epoch.load(Ordering::Acquire);

    let mut clips_to_render = {
        let _stage = StageTimer::begin("bg_render.collect_clips");
        collect_clips_needing_render(&timeline, sr)
    };
    let unfiltered_total = clips_to_render.len();
    // Denominator of the project-level summary: total clips needing render (constant during load).
    crate::commands::render_summary::set_project_total(unfiltered_total);
    // Stability guard (see root_pitch_assembly_pending): clips of unconverged roots count pending.
    let mut root_settled: std::collections::HashMap<String, bool> =
        std::collections::HashMap::new();
    clips_to_render.retain(|info| {
        let root_key = timeline
            .resolve_root_track_id(&info.clip.track_id)
            .unwrap_or_default();
        let settled = *root_settled
            .entry(root_key.clone())
            .or_insert_with(|| !root_pitch_assembly_pending(&timeline, &root_key));
        settled && is_clip_pitch_analysis_ready(&timeline, &info.clip)
    });
    let skipped_not_ready = unfiltered_total.saturating_sub(clips_to_render.len());
    RENDER_SCHEDULER
        .pitch_pending
        .store(skipped_not_ready > 0, Ordering::Release);

    // Drop clips that are already complete (see `retain_clips_needing_work`).
    let already_done = {
        let _stage = StageTimer::begin("bg_render.retain_needing_work");
        retain_clips_needing_work(&mut clips_to_render)
    };
    clips_to_render.sort_by(|a, b| a.clip.start_sec.total_cmp(&b.clip.start_sec));

    // Save len before clips_to_render is moved into the thread closure
    let total = clips_to_render.len();

    if total == 0 {
        // Nothing to do (all rendered, or waiting for pitch analysis); logged at `debug`, no dedup.
        let request = RENDER_SCHEDULER.request_seq.load(Ordering::Acquire);
        if already_done > 0 {
            debug_eprintln!(
                "[bg_render] idle: request={} {} clip(s) already rendered, {} waiting for pitch analysis",
                request,
                already_done,
                skipped_not_ready
            );
        } else {
            debug_eprintln!(
                "[bg_render] idle: request={} no clips need rendering (skipped_not_ready={})",
                request,
                skipped_not_ready
            );
        }
        RENDER_SCHEDULER.active.store(false, Ordering::Release);
        RENDER_SCHEDULER.cancel.store(false, Ordering::Release);

        // This may be the moment loading completes: report here (rate-limited to once per load).
        if skipped_not_ready == 0 {
            try_emit_render_cache_summary(&app);
        } else {
            schedule_settled_render_cache_summary(app.clone());
        }

        // Emit an active=false closing event, or the status badge may stick.
        let _ = app.emit(
            "playback_rendering_state",
            PlaybackRenderingStateEvent {
                active: false,
                progress: Some(1.0),
                target: Some("background".to_string()),
                pass: Some(render_pass_id),
            },
        );

        // A substantive frontend edit will trigger the next render by itself.
        return serde_json::json!({"ok": true, "rendered": 0});
    }

    log::info!(
        "[bg_render] starting background render: request={} {} clips, engine_sr={}, timeline_version={} ({} already done, {} not pitch-ready)",
        RENDER_SCHEDULER.request_seq.load(Ordering::Acquire),
        total,
        sr,
        render_timeline_version,
        already_done,
        skipped_not_ready
    );

    // Do NOT clear pending_rendered_keys here (snapshots resolve rendered clips through it).

    {
        let _stage = StageTimer::begin("bg_render.grow_caches");
        let mut rendered_cache = synth_clip_cache::global_rendered_clip_cache().lock_or_recover();
        let required = rendered_cache.len().saturating_add(total);
        rendered_cache.ensure_capacity(required);
    }
    {
        let breath_clips = total;
        let required = (breath_clips + breath_clips / 4).max(128);
        hnsep_onnx::ensure_cache_capacity(required);
    }
    {
        let mut breath_noise_cache =
            synth_clip_cache::global_breath_noise_cache().lock_or_recover();
        breath_noise_cache.ensure_capacity(total.max(1));
    }

    // Progress: clip-level from this loop, refined by `report_unit_progress_current`.
    renderer::progress::reset(total);

    let app_for_progress = app.clone();
    let progress_generation = render_generation;
    renderer::progress::set_callback(Some(Box::new(move |progress: f64| {
        // Events of an old-generation render thread must not refresh frontend state.
        if RENDER_SCHEDULER.generation.load(Ordering::Acquire) != progress_generation {
            return;
        }
        // Values here already passed the monotonic gate (`renderer::progress`).
        let _ = app_for_progress.emit(
            "playback_rendering_state",
            PlaybackRenderingStateEvent {
                active: true,
                progress: Some(progress),
                target: Some("background".to_string()),
                pass: Some(render_pass_id),
            },
        );
    })));

    drop(app_clone);

    std::thread::spawn(move || {
        // Panic isolation: a panic here must not leave RENDER_SCHEDULER.active stuck.
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            render_background_pass(
                app.clone(),
                &clips_to_render,
                total,
                render_timeline_version,
                &timeline,
                skipped_not_ready,
                render_generation,
                render_pass_id,
            );
        }));
        if outcome.is_err() {
            log::error!("[bg_render] render thread panicked; resetting flags");
            // Clean up only while the generation still belongs to this thread.
            if RENDER_SCHEDULER.generation.load(Ordering::Acquire) == render_generation {
                RENDER_SCHEDULER.active.store(false, Ordering::Release);
                RENDER_SCHEDULER.cancel.store(false, Ordering::Release);
                RENDER_SCHEDULER
                    .pitch_pending
                    .store(false, Ordering::Release);
            }
            let _ = app.emit(
                "playback_rendering_state",
                PlaybackRenderingStateEvent {
                    active: false,
                    progress: Some(1.0),
                    target: Some("background".to_string()),
                    pass: Some(render_pass_id),
                },
            );
        }
    });

    serde_json::json!({"ok": true, "rendering": total})
}

/// Playback focus (seconds) for reordering the render queue: transport position, else cursor.
fn playback_priority_sec(app: &tauri::AppHandle) -> f64 {
    let state = app.state::<AppState>();
    let engine = state.audio_engine.clone();
    if engine.is_playing() {
        // Audible position = base + elapsed (as the pause point of stop_audio).
        let pb = engine.snapshot_state();
        (pb.base_sec + pb.position_sec).max(0.0)
    } else {
        match state.timeline.lock() {
            Ok(tl) => tl.playhead_sec.max(0.0),
            Err(poisoned) => poisoned.into_inner().playhead_sec.max(0.0),
        }
    }
}

/// Render priority key `(is before the focus, clip start)`, ascending.
fn render_priority_key(start_sec: f64, length_sec: f64, anchor_sec: f64) -> (u8, f64) {
    let start = start_sec.max(0.0);
    let end = start + length_sec.max(0.0);
    let relevant = end > anchor_sec;
    (if relevant { 0 } else { 1 }, start)
}

/// Pick the next unstarted clip index by the live playback position (`None` when none remain).
fn select_next_render_index(
    clips_to_render: &[ClipRenderInfo],
    done: &[bool],
    app: &tauri::AppHandle,
) -> Option<usize> {
    let anchor_sec = playback_priority_sec(app);
    clips_to_render
        .iter()
        .enumerate()
        .filter(|(index, _)| !done.get(*index).copied().unwrap_or(true))
        .min_by(|(_, a), (_, b)| {
            let ka = render_priority_key(a.clip.start_sec, a.clip.length_sec, anchor_sec);
            let kb = render_priority_key(b.clip.start_sec, b.clip.length_sec, anchor_sec);
            match ka.0.cmp(&kb.0) {
                std::cmp::Ordering::Equal => ka.1.total_cmp(&kb.1),
                other => other,
            }
        })
        .map(|(index, _)| index)
}

/// Report the project-level render-cache reuse summary (at most once per load; design notes).
fn try_emit_render_cache_summary(app: &tauri::AppHandle) {
    use std::sync::atomic::Ordering;

    let summary = crate::commands::render_summary::snapshot();
    if !claim_load_summary_slot(summary.project_total) {
        return;
    }
    RENDER_SCHEDULER.summary_emitted_epoch.store(
        RENDER_SCHEDULER.pass_epoch.load(Ordering::Acquire),
        Ordering::Release,
    );
    let _ = app.emit(
        "render_cache_summary",
        serde_json::json!({
            "diskHits": summary.disk_hits,
            "total": summary.project_total,
            "rendered": summary.rendered,
            "failed": summary.failed,
            "misses": summary.rendered + summary.failed,
            "savedMs": summary.saved_ms,
            "persisted": summary.persisted,
        }),
    );
}

/// Try to take the summary report slot of this load; `true` means the caller emits the event.
/// `project_total == 0` never takes the slot; [`reset_load_summary_slot`] returns it.
fn claim_load_summary_slot(project_total: u64) -> bool {
    use std::sync::atomic::Ordering;
    if project_total == 0 {
        return false;
    }
    !RENDER_SCHEDULER
        .summary_reported
        .swap(true, Ordering::AcqRel)
}

/// Return the report slot (called on project open / new).
fn reset_load_summary_slot() {
    RENDER_SCHEDULER
        .summary_reported
        .store(false, std::sync::atomic::Ordering::Release);
}

/// Report the summary once after the quiet window unless a pass completed or analysis still runs.
fn schedule_settled_render_cache_summary(app: tauri::AppHandle) {
    use std::sync::atomic::Ordering;

    if RENDER_SCHEDULER
        .settle_timer_active
        .swap(true, Ordering::AcqRel)
    {
        return;
    }
    std::thread::spawn(move || {
        loop {
            let seen = RENDER_SCHEDULER.pass_epoch.load(Ordering::Acquire);
            std::thread::sleep(std::time::Duration::from_millis(RENDER_SUMMARY_SETTLE_MS));
            // Another pass completed (project switch included): restart the timing and
            // re-evaluate the new project state.
            if RENDER_SCHEDULER.pass_epoch.load(Ordering::Acquire) != seen {
                continue;
            }
            // Pitch analysis still running: loading has not converged, keep waiting.
            if pitch_analysis::batch_progress::get_clip_pitch_batch_progress().is_some() {
                continue;
            }
            break;
        }
        RENDER_SCHEDULER
            .settle_timer_active
            .store(false, Ordering::Release);
        if RENDER_SCHEDULER
            .summary_emitted_epoch
            .load(Ordering::Acquire)
            != RENDER_SCHEDULER.pass_epoch.load(Ordering::Acquire)
        {
            try_emit_render_cache_summary(&app);
        }
    });
}

/// Paired stage timing logs at `debug` level; Drop guarantees the `end` line.
struct StageTimer {
    name: &'static str,
    started: std::time::Instant,
}

impl StageTimer {
    fn begin(name: &'static str) -> Self {
        debug_eprintln!("[stage] begin={name}");
        Self {
            name,
            started: std::time::Instant::now(),
        }
    }
}

impl Drop for StageTimer {
    fn drop(&mut self) {
        debug_eprintln!(
            "[stage] end={} elapsed_ms={}",
            self.name,
            self.started.elapsed().as_millis()
        );
    }
}

/// A clip taking longer than this gets its own warning (normal synthesis takes hundreds of ms).
const SLOW_CLIP_WARN_THRESHOLD: std::time::Duration = std::time::Duration::from_secs(5);

/// Minimum interval (ms) between engine snapshot refreshes (each is an O(clips) rebuild).
const SNAPSHOT_REFRESH_MIN_MS: u128 = 200;

/// One round of the background render loop (render thread; the caller isolates panics).
fn render_background_pass(
    app: tauri::AppHandle,
    clips_to_render: &[ClipRenderInfo],
    total: usize,
    render_timeline_version: u64,
    timeline: &crate::state::TimelineState,
    skipped_not_ready: usize,
    render_generation: u64,
    render_pass_id: u64,
) {
    use std::sync::atomic::Ordering;

    {
        let cache_log = hifishifter_kernel::log_policy::probes_enabled();
        // Master switch of per-clip trace logs (see the begin/done note below).
        let debug = hifishifter_kernel::log_policy::probes_enabled();
        let started_at = std::time::Instant::now();
        // Baseline of the persist-admission counters (the delta at round end is this round's).
        let admission_before = render_cache::admission_counters();

        let mut rendered_count = 0u32;
        let mut cache_hit_count = 0u32;
        let mut cache_miss_count = 0u32;
        let mut render_success_count = 0u32;
        let mut render_failed_count = 0u32;
        // Persistent (disk) cache hits: feedback for "how much this open saved".
        let mut disk_hit_count = 0u32;
        let mut disk_load_elapsed = std::time::Duration::ZERO;
        let mut cache_probe_elapsed = std::time::Duration::ZERO;
        let mut render_elapsed = std::time::Duration::ZERO;
        // Throttle timestamp of engine snapshot refresh (see the note at the loop end).
        let mut last_snapshot_refresh: Option<std::time::Instant> = None;
        let mut cancelled = false;
        let mut pending_clip_ids_written: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        // Progress events start only with real synthesis (no flash on all-cache-hit rounds).
        let mut rendering_started = false;
        // Background pre-render tracks the global `RENDER_SCHEDULER.cancel` (set by timeline edits).
        let cancel_token = crate::commands::render_cancel::RenderCancelToken::background();

        // Next clip is picked by live playback position; reordering only affects unstarted entries.
        let mut done = vec![false; clips_to_render.len()];
        loop {
            let next_index = select_next_render_index(clips_to_render, &done, &app);
            let Some(index) = next_index else {
                break;
            };
            done[index] = true;
            let clip_render_info = &clips_to_render[index];
            let clip_started_at = std::time::Instant::now();
            // Per-clip begin/done are trace-level logs (high log verbosity only).
            if debug {
                log::warn!(
                    "[bg_render] clip {}/{} begin clip_id={} start_sec={:.3}",
                    rendered_count + 1,
                    total,
                    clip_render_info.clip.id,
                    clip_render_info.clip.start_sec
                );
            }

            // Only a restart request pending longer than the quiet window escalates to a cancel.
            if RENDER_SCHEDULER.restart_needed.load(Ordering::Relaxed)
                && bg_render_restart_request_is_stale(
                    RENDER_SCHEDULER
                        .restart_requested_at_ms
                        .load(Ordering::Relaxed),
                    now_millis(),
                )
            {
                // Use request_global_cancel (the epoch must advance), not a direct store.
                crate::commands::render_cancel::request_global_cancel();
            }
            // Check the cancel flag (set when the user re-edits parameters during rendering).
            if RENDER_SCHEDULER.cancel.load(Ordering::Relaxed) {
                log::warn!(
                    "[bg_render] cancel flag detected at clip {}/{}",
                    rendered_count,
                    total
                );
                cancelled = true;
                break;
            }
            // Every 32 clips, check whether the timeline version changed.
            if rendered_count.is_multiple_of(32) {
                let state = app.state::<AppState>();
                let changed =
                    state.timeline_version.load(Ordering::Acquire) != render_timeline_version;
                if changed {
                    cancelled = true;
                    break;
                }
            }

            let cache_probe_started_at = std::time::Instant::now();
            let mut base_entry = {
                let mut cache = synth_clip_cache::global_rendered_clip_cache().lock_or_recover();
                cache.get(&clip_render_info.cache_key).cloned()
            };
            cache_probe_elapsed += cache_probe_started_at.elapsed();

            if base_entry.is_some() {
                cache_hit_count += 1;
                if cache_log {
                    log::warn!(
                        "[bg_render][cache] HIT clip_id={} hash={:#018x}",
                        clip_render_info.clip.id,
                        clip_render_info.cache_key.param_hash
                    );
                }
                synth_clip_cache::register_pending_rendered_key(
                    &clip_render_info.clip.id,
                    clip_render_info.cache_key.clone(),
                );
                pending_clip_ids_written.insert(clip_render_info.clip.id.clone());
            }

            // Disk read-back on a memory miss (disk I/O only here; the audio callback never reads).
            if base_entry.is_none() && render_cache::enabled() {
                let disk_started_at = std::time::Instant::now();
                if let Some(entry) =
                    render_cache::load_rendered(&clip_render_info.cache_key, clip_render_info.sr)
                {
                    disk_load_elapsed += disk_started_at.elapsed();
                    disk_hit_count += 1;
                    // Project-level summary: accumulated per clip (kept across pass restarts).
                    crate::commands::render_summary::note(
                        &clip_render_info.clip.id,
                        crate::commands::render_summary::ClipOutcome::DiskHit,
                        std::time::Duration::ZERO,
                    );
                    if cache_log {
                        log::warn!(
                            "[bg_render][cache] DISK HIT clip_id={} hash={:#018x} load_ms={}",
                            clip_render_info.clip.id,
                            clip_render_info.cache_key.param_hash,
                            disk_started_at.elapsed().as_millis()
                        );
                    }
                    {
                        let mut cache =
                            synth_clip_cache::global_rendered_clip_cache().lock_or_recover();
                        cache.insert(clip_render_info.cache_key.clone(), entry.clone());
                    }
                    synth_clip_cache::register_pending_rendered_key(
                        &clip_render_info.clip.id,
                        clip_render_info.cache_key.clone(),
                    );
                    pending_clip_ids_written.insert(clip_render_info.clip.id.clone());
                    if let Ok(mut state_mgr) =
                        clip_rendering_state::global_clip_rendering_state().lock()
                    {
                        state_mgr.set_state(
                            &clip_render_info.clip.id,
                            clip_rendering_state::ClipRenderingState::Ready,
                            1.0,
                            None,
                        );
                    }
                    base_entry = Some(entry);
                } else {
                    disk_load_elapsed += disk_started_at.elapsed();
                }
            }

            if base_entry.is_none() {
                cache_miss_count += 1;
                if cache_log {
                    log::warn!(
                        "[bg_render][cache] MISS clip_id={} hash={:#018x}",
                        clip_render_info.clip.id,
                        clip_render_info.cache_key.param_hash
                    );
                    // Attribution: a disk hit after excluding an input means it drifted.
                    log_render_key_drift(timeline, &clip_render_info.clip, clip_render_info.sr);
                }
                if !rendering_started {
                    rendering_started = true;
                    // Light the progress bar on the first miss.
                    let progress = renderer::progress::gated_fraction()
                        .unwrap_or_else(renderer::progress::current_fraction);
                    let _ = app.emit(
                        "playback_rendering_state",
                        PlaybackRenderingStateEvent {
                            active: true,
                            progress: Some(progress),
                            target: Some("background".to_string()),
                            pass: Some(render_pass_id),
                        },
                    );
                }
                if let Ok(mut state_mgr) =
                    clip_rendering_state::global_clip_rendering_state().lock()
                {
                    state_mgr.set_state(
                        &clip_render_info.clip.id,
                        clip_rendering_state::ClipRenderingState::Rendering,
                        0.0,
                        None,
                    );
                }

                let render_started_at = std::time::Instant::now();
                match hifishifter_kernel::clip_render::render_single_clip(
                    timeline,
                    &clip_render_info.clip,
                    clip_render_info.sr,
                    &|| cancel_token.is_cancelled(),
                ) {
                    Ok(rendered) => {
                        render_elapsed += render_started_at.elapsed();
                        let stereo_pcm = rendered.rendered_stereo;
                        let frames = (stereo_pcm.len() / 2) as u64;
                        let entry = synth_clip_cache::RenderedClipCacheEntry {
                            pcm_stereo: std::sync::Arc::new(stereo_pcm),
                            breath_noise_stereo: rendered
                                .breath_noise_stereo
                                .map(std::sync::Arc::new),
                            frames,
                            sample_rate: clip_render_info.sr,
                            rendered_take_id: clip_render_info.clip.active_take_id.clone(),
                        };

                        let mut cache =
                            synth_clip_cache::global_rendered_clip_cache().lock_or_recover();
                        cache.insert(clip_render_info.cache_key.clone(), entry.clone());
                        synth_clip_cache::register_pending_rendered_key(
                            &clip_render_info.clip.id,
                            clip_render_info.cache_key.clone(),
                        );
                        pending_clip_ids_written.insert(clip_render_info.clip.id.clone());

                        // Persist asynchronously (filters are inside store_*).
                        render_cache::store_rendered(&clip_render_info.cache_key, &entry);

                        base_entry = Some(entry);
                        render_success_count += 1;
                        // Project-level summary: clips really re-synthesized this time (deduped).
                        crate::commands::render_summary::note(
                            &clip_render_info.clip.id,
                            crate::commands::render_summary::ClipOutcome::Rendered,
                            render_started_at.elapsed(),
                        );
                    }
                    Err(e) => {
                        if e == CLIP_RENDER_CANCELLED_ERR {
                            cancelled = true;
                            break;
                        }
                        render_elapsed += render_started_at.elapsed();
                        log::error!(
                            "[bg_render] clip render failed: clip_id={} err={}",
                            clip_render_info.clip.id,
                            e
                        );
                        render_failed_count += 1;
                        crate::commands::render_summary::note(
                            &clip_render_info.clip.id,
                            crate::commands::render_summary::ClipOutcome::Failed,
                            std::time::Duration::ZERO,
                        );
                        if let Ok(mut state_mgr) =
                            clip_rendering_state::global_clip_rendering_state().lock()
                        {
                            state_mgr.set_state(
                                &clip_render_info.clip.id,
                                clip_rendering_state::ClipRenderingState::Failed,
                                0.0,
                                Some(e.clone()),
                            );
                        }
                    }
                }
            }

            if base_entry.is_some() {
                if let Ok(mut state_mgr) =
                    clip_rendering_state::global_clip_rendering_state().lock()
                {
                    state_mgr.set_state(
                        &clip_render_info.clip.id,
                        clip_rendering_state::ClipRenderingState::Ready,
                        1.0,
                        None,
                    );
                }
            }

            rendered_count += 1;
            // Advance clip progress; emit only when the bar is lit and the gate yields a new value.
            renderer::progress::advance_clip();
            if rendering_started {
                if let Some(progress) = renderer::progress::gated_fraction() {
                    let _ = app.emit(
                        "playback_rendering_state",
                        PlaybackRenderingStateEvent {
                            active: true,
                            progress: Some(progress),
                            target: Some("background".to_string()),
                            pass: Some(render_pass_id),
                        },
                    );
                }
            }
            let clip_elapsed = clip_started_at.elapsed();
            crate::commands::render_stats::record_render_ms(clip_elapsed.as_secs_f64() * 1000.0);
            if clip_elapsed >= SLOW_CLIP_WARN_THRESHOLD {
                log::warn!(
                    "[bg_render] clip {}/{} was slow: clip_id={} elapsed_ms={}",
                    rendered_count,
                    total,
                    clip_render_info.clip.id,
                    clip_elapsed.as_millis()
                );
            } else if debug {
                log::warn!(
                    "[bg_render] clip {}/{} done clip_id={} elapsed_ms={}",
                    rendered_count,
                    total,
                    clip_render_info.clip.id,
                    clip_elapsed.as_millis()
                );
            }

            // Clip done: push a snapshot refresh (ends "wait in place"; throttled to
            // `SNAPSHOT_REFRESH_MIN_MS`, with one unconditional refresh at round end).
            let now = std::time::Instant::now();
            let refresh_due = last_snapshot_refresh
                .map(|prev| now.duration_since(prev).as_millis() >= SNAPSHOT_REFRESH_MIN_MS)
                .unwrap_or(true);
            if refresh_due {
                last_snapshot_refresh = Some(now);
                let engine = app.state::<AppState>().audio_engine.clone();
                engine.refresh_rendered_snapshot();
            }
        }

        // Round end: refresh unconditionally (also when canceled) to publish the last clips.
        {
            let engine = app.state::<AppState>().audio_engine.clone();
            engine.refresh_rendered_snapshot();
        }

        // Common wrap-up (completed or canceled): persist-admission delta of this round.
        let admission = render_cache::admission_counters().since(&admission_before);
        crate::commands::render_summary::add_admission(admission.accepted);

        RENDER_SCHEDULER.pass_epoch.fetch_add(1, Ordering::AcqRel);

        if cancelled {
            // A new round already started (generation changed): the old thread just exits.
            if RENDER_SCHEDULER.generation.load(Ordering::Acquire) != render_generation {
                return;
            }
            renderer::progress::set_callback(None);
            for clip_id in pending_clip_ids_written {
                synth_clip_cache::remove_pending_rendered_key(&clip_id);
            }
            RENDER_SCHEDULER.active.store(false, Ordering::Release);
            RENDER_SCHEDULER.cancel.store(false, Ordering::Release);
            // Round canceled: clear the "pitch analysis unfinished" mark.
            RENDER_SCHEDULER
                .pitch_pending
                .store(false, Ordering::Release);

            // Check whether an immediate restart is needed (set when parameters are re-edited).
            if RENDER_SCHEDULER
                .restart_needed
                .swap(false, Ordering::AcqRel)
            {
                log::warn!(
                    "[bg_render] cancelled by new edit (rendered {}/{}), restarting with fresh params...",
                    rendered_count, total
                );
                // Start the new round directly without an intermediate completion event.
                start_background_render(app.clone());
                return;
            }

            // A cancel without restart ends the chain here: emit a completion event.
            let _ = app.emit(
                "playback_rendering_state",
                PlaybackRenderingStateEvent {
                    active: false,
                    progress: Some(1.0),
                    target: Some("background".to_string()),
                    pass: Some(render_pass_id),
                },
            );
            return;
        }

        // Render done. Do not call engine.update_timeline here (feedback loop via
        // handle_update_timeline).

        if cache_log {
            log::warn!(
                "[bg_render][cache] DONE total={} hit={} disk_hit={} miss={} rendered_ok={} rendered_fail={} cache_probe_ms={:.2} disk_load_ms={:.2} render_ms={:.2} total_ms={:.2}",
                total,
                cache_hit_count,
                disk_hit_count,
                cache_miss_count,
                render_success_count,
                render_failed_count,
                cache_probe_elapsed.as_secs_f64() * 1000.0,
                disk_load_elapsed.as_secs_f64() * 1000.0,
                render_elapsed.as_secs_f64() * 1000.0,
                started_at.elapsed().as_secs_f64() * 1000.0
            );
        }
        // Persist-admission results: `accepted` = handed to the writer, `stored` = really written.
        let admission = render_cache::admission_counters().since(&admission_before);
        let stored_this_pass = render_cache::session_stored();
        log::warn!(
            "[bg_render] complete: {} clips, {} hit ({} from disk), {} miss, {} ok, {} fail in {:.2}s",
            total,
            cache_hit_count + disk_hit_count,
            disk_hit_count,
            cache_miss_count,
            render_success_count,
            render_failed_count,
            started_at.elapsed().as_secs_f64()
        );
        // Admission failures are silent: log only real rejections, with reasons.
        if admission.accepted > 0 || admission.skipped > 0 {
            log::warn!(
                "[render_cache] pass admission: accepted={} skipped={} [{}] (stored_total={})",
                admission.accepted,
                admission.skipped,
                if admission.skipped > 0 {
                    admission.reason_summary()
                } else {
                    "none".to_string()
                },
                stored_this_pass
            );
        }

        // An old-generation thread finishing must not clean the new round's global state.
        if RENDER_SCHEDULER.generation.load(Ordering::Acquire) != render_generation {
            return;
        }

        renderer::progress::set_callback(None);
        RENDER_SCHEDULER.active.store(false, Ordering::Release);
        RENDER_SCHEDULER.cancel.store(false, Ordering::Release);

        // Follow-up round for clips skipped for unfinished analysis (see should_follow_up_render).
        let transport_playing = app.state::<AppState>().audio_engine.is_playing();
        if should_follow_up_render(skipped_not_ready, render_success_count)
            && (RENDER_SCHEDULER.auto_enabled.load(Ordering::Relaxed) || transport_playing)
        {
            log::warn!(
                "[bg_render] follow-up pass needed: {} clip(s) were not pitch-ready, {} clip(s) newly rendered in this pass",
                skipped_not_ready, render_success_count
            );
            start_background_render(app.clone());
            return;
        }
        if skipped_not_ready > 0 && render_success_count == 0 {
            log::warn!(
                "[bg_render] {} clip(s) still not pitch-ready but this pass made no new progress; waiting for pitch analysis completion instead of re-rendering",
                skipped_not_ready
            );
        }

        // If an edit-triggered restart request arrived meanwhile, start a new round at once.
        if RENDER_SCHEDULER
            .restart_needed
            .swap(false, Ordering::AcqRel)
        {
            log::warn!("[bg_render] completed but restart was requested during finalization, starting new render");
            start_background_render(app.clone());
            return;
        }

        let _ = app.emit(
            "playback_rendering_state",
            PlaybackRenderingStateEvent {
                active: false,
                progress: Some(1.0),
                target: Some("background".to_string()),
                pass: Some(render_pass_id),
            },
        );

        // Reuse summary: reported once after load convergence (`skipped_not_ready == 0`); fallback
        // is `schedule_settled_render_cache_summary`.
        if skipped_not_ready == 0 {
            try_emit_render_cache_summary(&app);
        } else {
            schedule_settled_render_cache_summary(app.clone());
        }
    }
}

/// Cancel the background and foreground pre-render; called **unconditionally** on project switch.
pub(super) fn cancel_background_render(app: Option<&tauri::AppHandle>) -> serde_json::Value {
    use std::sync::atomic::Ordering;
    let was_active = RENDER_SCHEDULER.active.swap(false, Ordering::AcqRel);
    if was_active {
        // Exit at the next clip boundary (request_global_cancel advances the epoch).
        crate::commands::render_cancel::request_global_cancel();
    } else {
        // With no background render running, never leave a cancel signal behind (it would abort
        // every later foreground pre-render): reset the flag actively.
        RENDER_SCHEDULER.cancel.store(false, Ordering::Release);
    }
    RENDER_SCHEDULER
        .restart_needed
        .store(false, Ordering::Release);
    RENDER_SCHEDULER
        .pitch_pending
        .store(false, Ordering::Release);
    RENDER_SCHEDULER.generation.fetch_add(1, Ordering::AcqRel);
    // Reset the reuse summary (one load boundary) and advance the pass epoch.
    crate::commands::render_summary::reset();
    RENDER_SCHEDULER.pass_epoch.fetch_add(1, Ordering::AcqRel);
    RENDER_SCHEDULER.request_seq.store(0, Ordering::Release);
    reset_load_summary_slot();
    log::warn!("[bg_render] cancel requested, was_active={was_active}");
    if let Some(app) = app {
        let _ = app.emit(
            "playback_rendering_state",
            PlaybackRenderingStateEvent {
                active: false,
                progress: Some(1.0),
                target: Some("background".to_string()),
                pass: Some(RENDER_SCHEDULER.pass_epoch.load(Ordering::Acquire)),
            },
        );
    }
    serde_json::json!({"ok": true, "was_active": was_active})
}

#[cfg(test)]
mod tests;
