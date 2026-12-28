//! `AppState`: the **runtime container** of the timeline state.
//!
//! Design notes: docs/backend/src-tauri/state/app.md

use super::model::*;
use crate::audio_engine::AudioEngine;
use hifishifter_kernel::models::{
    ModelConfig, ModelConfigPayload, ProjectMetaPayload, RuntimeInfoPayload, TimelineStatePayload,
};
use hifishifter_kernel::sync::{MutexExt, RwLockExt};
use hifishifter_kernel::{config, hfspeaks_v2, notebook_assets, pitch_analysis};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock, RwLock};

/// The state field set of `AppState` (built in `Default`, nowhere else besides `AppState::new`).
#[derive(Debug, Clone, Default)]
pub struct RuntimeState {
    pub device: String,
    pub model_loaded: bool,
    pub audio_loaded: bool,
    pub has_synthesized: bool,

    pub synthesized_wav_path: Option<String>,
}

/// RAII inflight marker of a waveform mipmap computation: inserts `key` into `waveform_inflight`
/// on construction; Drop (also on panic unwind and early return) removes it and wakes all
/// condvar waiters, so a panic mid-computation cannot leave the marker behind forever.
struct WaveformInflightGuard<'a> {
    state: &'a AppState,
    key: String,
}

impl<'a> WaveformInflightGuard<'a> {
    /// Inserts the marker immediately (idempotent: HashSet insert).
    fn acquire(state: &'a AppState, key: &str) -> Self {
        let mut inflight = state.waveform_inflight.lock_or_recover();
        inflight.insert(key.to_string());
        Self {
            state,
            key: key.to_string(),
        }
    }
}

impl Drop for WaveformInflightGuard<'_> {
    fn drop(&mut self) {
        self.state.remove_waveform_inflight(&self.key);
    }
}

pub struct AppState {
    pub timeline: std::sync::Mutex<TimelineState>,
    pub timeline_version: std::sync::atomic::AtomicU64,

    /// Payload version: **incremented once per `TimelineStatePayload` built**. Distinct from
    /// `timeline_version` (content changed: save-race detection and background-render invalidation;
    /// it must only increase on content changes). `payload_revision` only serves the frontend's
    /// out-of-order reply arbitration (see `TimelineStatePayload::revision`); increment + read
    /// inside the lock is an atomic pair.
    pub payload_revision: std::sync::atomic::AtomicU64,
    pub param_curve_revision: std::sync::atomic::AtomicU64,
    pub timeline_history: std::sync::Mutex<TimelineHistory>,
    pub project: std::sync::Mutex<ProjectState>,
    pub runtime: std::sync::Mutex<RuntimeState>,

    /// Current UI locale reported by the frontend (e.g. "en-US", "zh-CN").
    /// Used to localize native dialogs implemented in Rust.
    pub ui_locale: RwLock<String>,

    /// When true, `checkpoint_timeline` calls are suppressed.
    /// Used by begin_undo_group / end_undo_group to group multiple
    /// backend operations into a single undo entry.
    pub suppress_checkpoints: std::sync::atomic::AtomicBool,

    pub waveform_cache_dir: std::sync::Mutex<PathBuf>,

    /// V2 multi-level mipmap waveform cache (key = source_path)
    pub waveform_cache_v2: std::sync::Mutex<hfspeaks_v2::WaveformPeakCache>,

    /// Inflight deduplication for waveform peak computation.
    /// When a file is being computed, its source_path is in this set.
    /// Other threads calling get_or_compute for the same path will wait
    /// on the Condvar until computation finishes, then read from cache.
    pub waveform_inflight: std::sync::Mutex<std::collections::HashSet<String>>,
    pub waveform_inflight_cv: std::sync::Condvar,

    /// In-memory cache of clipboard MIDI bytes, keyed by GUID (first 8 bytes of blake3 hash, hex).
    pub clipboard_midi_cache: std::sync::Mutex<std::collections::VecDeque<(String, Vec<u8>)>>,

    /// In-process UI settings cache: `ripple_settings` / `split_transition_options` are read on
    /// every drag tick while holding the timeline lock, so disk read + JSON parsing each time
    /// would do slow I/O inside the global lock. Kept by get/save_ui_settings, loaded from disk on
    /// first access.
    pub cached_ui_settings: std::sync::RwLock<Option<std::sync::Arc<config::UiSettings>>>,

    // Set in Tauri setup. Used for async notifications.
    pub app_handle: OnceLock<tauri::AppHandle>,

    /// Kernel event sink: kernel modules (incl. background tasks here) emit progress events
    /// through it without knowing Tauri; injected by `app_events::install` at setup.
    pub events: OnceLock<hifishifter_kernel::events::SharedEventSink>,

    // Current pitch analysis progress (for polling from frontend)
    pub pitch_analysis_progress:
        std::sync::RwLock<Option<pitch_analysis::PitchOrigAnalysisProgressEvent>>,

    // Clip-level pitch analysis cache for performance optimization

    // Timeline snapshot for incremental pitch refresh (keyed by root_track_id)
    pub audio_engine: AudioEngine,

    /// Transport command serialization lock (leaf lock: take it before timeline, never the
    /// reverse). Tauri sync commands run concurrently on a blocking pool, so `set_transport` /
    /// `play_original` / `stop_audio` / `get_playback_state` have no ordering; out-of-order runs
    /// let stop kill a just-started play or interleave with play's `timeline.playhead_sec`
    /// read-modify, splitting the frontend state. All four run totally ordered under this lock.
    /// The heaviest work inside is the metronome click-table rebuild (ms), so 30 Hz polling
    /// contention is negligible; the render thread spawned by play_original does not hold it.
    pub transport_lock: std::sync::Mutex<()>,

    /// The active recording session (None when not recording).
    pub recording: std::sync::Mutex<Option<crate::recording::ActiveRecording>>,
    /// Recording-start mutex (CAS): the device-ready wait takes up to 8 s and must not run inside
    /// the `recording` lock, or meter polling (current_state) would block for the whole wait.
    pub recording_starting: std::sync::atomic::AtomicBool,

    /// App config directory for persisting recent projects etc.
    pub config_dir: OnceLock<std::path::PathBuf>,

    /// Project path to open passed via startup arguments (consumed once).
    pub pending_startup_project_path: Mutex<Option<String>>,

    /// Whether the frontend has registered its external-open listener. macOS LaunchServices
    /// delivers paths via RunEvent::Opened, possibly before the frontend mounts: the frontend
    /// listens, then calls mark_frontend_ready; only then does Rust emit directly, earlier paths
    /// stay pending.
    pub frontend_ready: std::sync::atomic::AtomicBool,

    /// The "unsaved import session" id of this run (generated lazily once). The process is the
    /// boundary: several import batches in one process share one session directory; old sessions
    /// are reclaimed after 7 days (see `media_paths::prune_unsaved_sessions`).
    pub import_session: OnceLock<String>,
}

/// Builds a synthetic payload **without a version** (error / placeholder responses). It does not
/// describe the current timeline (e.g. `import_audio_bytes_error` returns an empty timeline +
/// `ok = false`); stamping it with the latest version would let it **beat the real state** in
/// frontend version comparisons and blank the user's project; hence not `timeline_payload`.
pub fn unversioned_timeline_payload(tl: &TimelineState) -> TimelineStatePayload {
    tl.to_payload()
}

impl Default for AppState {
    fn default() -> Self {
        Self::with_audio_engine(AudioEngine::new())
    }
}

impl AppState {
    /// Shared field assembly: product Default builds the real engine; test fixtures inject a
    /// device-less engine explicitly.
    fn with_audio_engine(audio_engine: AudioEngine) -> Self {
        Self {
            timeline: std::sync::Mutex::new(TimelineState::default()),
            timeline_version: std::sync::atomic::AtomicU64::new(0),
            payload_revision: std::sync::atomic::AtomicU64::new(0),
            param_curve_revision: std::sync::atomic::AtomicU64::new(0),
            timeline_history: std::sync::Mutex::new(TimelineHistory::default()),
            project: std::sync::Mutex::new(ProjectState::default()),
            runtime: std::sync::Mutex::new(RuntimeState {
                device: "tauri".to_string(),
                synthesized_wav_path: None,
                ..RuntimeState::default()
            }),

            ui_locale: RwLock::new("en-US".to_string()),

            suppress_checkpoints: std::sync::atomic::AtomicBool::new(false),

            waveform_cache_dir: std::sync::Mutex::new(hfspeaks_v2::default_cache_dir()),
            waveform_cache_v2: std::sync::Mutex::new(hfspeaks_v2::WaveformPeakCache::default()),

            waveform_inflight: std::sync::Mutex::new(std::collections::HashSet::new()),
            waveform_inflight_cv: std::sync::Condvar::new(),
            clipboard_midi_cache: std::sync::Mutex::new(std::collections::VecDeque::new()),
            cached_ui_settings: std::sync::RwLock::new(None),

            app_handle: OnceLock::new(),
            events: OnceLock::new(),
            pitch_analysis_progress: std::sync::RwLock::new(None),

            audio_engine,
            transport_lock: std::sync::Mutex::new(()),
            recording: std::sync::Mutex::new(None),
            recording_starting: std::sync::atomic::AtomicBool::new(false),
            config_dir: OnceLock::new(),
            pending_startup_project_path: Mutex::new(None),
            frontend_ready: std::sync::atomic::AtomicBool::new(false),
            import_session: OnceLock::new(),
        }
    }
}

impl AppState {
    pub fn bump_timeline_version(&self) -> u64 {
        self.param_curve_revision
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        self.timeline_version
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel)
            .saturating_add(1)
    }

    /// Builds a versioned timeline payload: the **only** entry in the repo allowed to build
    /// `TimelineStatePayload` content (guarded by `scripts/check-timeline-payload-gate.py`); the
    /// version is the frontend's sole basis for out-of-order arbitration. Calling convention: the
    /// caller **must** already hold the `self.timeline` lock and pass `&*guard`, so version
    /// increment and state read happen in one lock and version order equals state order.
    pub fn timeline_payload(&self, tl: &TimelineState) -> TimelineStatePayload {
        let revision = self.next_payload_revision();
        let mut payload = tl.to_payload();
        payload.revision = Some(revision);
        payload.params_revision = Some(
            self.param_curve_revision
                .load(std::sync::atomic::Ordering::Acquire),
        );
        payload
    }

    /// **Scoped payload**: describes only the clips in `clip_ids` (the rest keep their values).
    /// Same convention as `timeline_payload`: the version is taken under the lock, so both kinds
    /// share one monotonic sequence.
    pub fn timeline_payload_scoped(
        &self,
        tl: &TimelineState,
        clip_ids: &[String],
    ) -> TimelineStatePayload {
        let revision = self.next_payload_revision();
        let mut payload = tl.to_payload_scoped(clip_ids);
        payload.revision = Some(revision);
        payload.params_revision = Some(
            self.param_curve_revision
                .load(std::sync::atomic::Ordering::Acquire),
        );
        payload
    }
    /// Takes the next payload version (the only increment point in the repo). Exposed separately
    /// because the lite payload path also needs a version, from the same counter.
    pub fn next_payload_revision(&self) -> u64 {
        self.payload_revision
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel)
            .saturating_add(1)
    }
    /// Slim timeline payload (skips waveform_preview / pitch_range / midi_note_data). Same
    /// convention as `timeline_payload`: version taken under the lock, one monotonic sequence.
    pub fn timeline_payload_lite(&self, tl: &TimelineState) -> TimelineStatePayload {
        let revision = self.next_payload_revision();
        let mut payload = tl.to_payload_lite();
        payload.revision = Some(revision);
        payload.params_revision = Some(
            self.param_curve_revision
                .load(std::sync::atomic::Ordering::Acquire),
        );
        payload
    }

    /// Absolute path of the current project (`None` when unsaved). Import destinations depend on
    /// whether the project is saved (see `hifishifter_kernel::media_paths`); a single reader keeps
    /// that decision in one place and the lock short.
    pub fn current_project_path(&self) -> Option<std::path::PathBuf> {
        let project = self.project.lock_or_recover();
        project.path.as_ref().map(std::path::PathBuf::from)
    }

    /// Id of the unsaved import session (stable within the process).
    pub fn import_session_id(&self) -> &str {
        self.import_session.get_or_init(|| {
            format!(
                "{}-{}",
                chrono::Local::now().format("%Y%m%d-%H%M%S"),
                &uuid::Uuid::new_v4().simple().to_string()[..8]
            )
        })
    }

    /// Unsaved import session directory (`None` when the local data root is unavailable).
    pub fn import_session_dir(&self) -> Option<std::path::PathBuf> {
        let root = hifishifter_kernel::app_paths::local_data_dir()?;
        Some(hifishifter_kernel::media_paths::unsaved_session_dir(
            &root,
            self.import_session_id(),
        ))
    }

    pub fn set_pending_startup_project_path(&self, path: Option<String>) {
        let mut guard = self.pending_startup_project_path.lock_or_recover();
        *guard = path;
    }

    pub fn take_pending_startup_project_path(&self) -> Option<String> {
        let mut guard = self.pending_startup_project_path.lock_or_recover();
        guard.take()
    }

    /// Whether pending is exactly this path (avoids opening twice when macOS delivers one file via
    /// both argv and an Apple Event). **Read only, not taken**: consuming stays with the frontend,
    /// or an Opened between mark-ready and consume would eat the path.
    #[cfg(target_os = "macos")]
    pub fn pending_startup_project_path_matches(&self, path: &str) -> bool {
        let guard = self.pending_startup_project_path.lock_or_recover();
        guard.as_deref() == Some(path)
    }

    /// Marks the frontend listener ready (called by the mark_frontend_ready command).
    pub fn mark_frontend_ready(&self) {
        self.frontend_ready
            .store(true, std::sync::atomic::Ordering::Release);
    }

    /// Whether the frontend is ready. Acquire/Release orders the pending write before the check.
    #[cfg(target_os = "macos")]
    pub fn is_frontend_ready(&self) -> bool {
        self.frontend_ready
            .load(std::sync::atomic::Ordering::Acquire)
    }

    /// Invalidates the waveform peak cache of a source path (memory cache + inflight marker).
    /// Called when a source file is replaced (even at the same path) so the next request
    /// recomputes instead of returning the old file's peaks.
    pub fn invalidate_waveform_cache_for_path(&self, source_path: &str) {
        {
            let mut cache_v2 = self
                .waveform_cache_v2
                .lock()
                .unwrap_or_else(|e: std::sync::PoisonError<_>| e.into_inner());
            cache_v2.remove(source_path);
        }
        // Also remove the inflight marker (a running computation is invalidated and recomputed)
        self.remove_waveform_inflight(source_path);
    }

    pub fn clear_waveform_cache(&self) -> hfspeaks_v2::ClearStats {
        // Clear the v2 memory cache
        {
            let mut cache_v2 = self
                .waveform_cache_v2
                .lock()
                .unwrap_or_else(|e: std::sync::PoisonError<_>| e.into_inner());
            cache_v2.clear();
        }

        let cache_dir = {
            self.waveform_cache_dir
                .lock()
                .unwrap_or_else(|e: std::sync::PoisonError<_>| e.into_inner())
                .clone()
        };
        hfspeaks_v2::clear_cache_dir(&cache_dir)
    }

    /// Gets or computes v2 multi-level mipmap peak data: memory cache first, then disk cache, then
    /// compute. Inflight dedup: if another thread computes the same file this one waits and reads
    /// the cache afterwards (no duplicate work or progress events). The first computation pushes
    /// progress through the Tauri event `waveform_analysis_progress`.
    pub fn get_or_compute_waveform_peaks_v2(
        &self,
        source_path: &str,
    ) -> Result<std::sync::Arc<hfspeaks_v2::HfsPeakFile>, String> {
        if source_path.trim().is_empty() {
            return Err("empty source_path".to_string());
        }

        // -- 1. memory cache --
        {
            let mut cache = self
                .waveform_cache_v2
                .lock()
                .unwrap_or_else(|e: std::sync::PoisonError<_>| e.into_inner());
            if let Some(found) = cache.get(source_path) {
                // Cache hit: emit the cached status event
                if let Some(handle) = self.app_handle.get() {
                    use tauri::Emitter;
                    let _ = handle.emit(
                        "waveform_analysis_progress",
                        serde_json::json!({
                            "sourcePath": source_path,
                            "progress": 1.0,
                            "status": "cached",
                        }),
                    );
                }
                return Ok(found.clone() as std::sync::Arc<hfspeaks_v2::HfsPeakFile>);
            }
        }

        // -- 2. inflight dedup --
        // The return value of insert decides "I am the computer": contains-then-insert let two
        // threads pass the check and both compute; HashSet::insert picks one winner atomically.
        {
            let mut inflight = self.waveform_inflight.lock_or_recover();

            if !inflight.insert(source_path.to_string()) {
                // Another thread is computing this file: wait for the Condvar. Use a timeout: the
                // RAII guard only covers panic, and a computing thread **hung** in a decoder /
                // network drive would block all later requests forever; after the timeout this
                // thread recomputes (a duplicate computation beats a permanent hang).
                let key = source_path.to_string();
                let (_inflight_again, wait_result) = self
                    .waveform_inflight_cv
                    .wait_timeout_while(inflight, std::time::Duration::from_secs(30), |set| {
                        set.contains(&*key)
                    })
                    .unwrap_or_else(|e| e.into_inner());

                if wait_result.timed_out() {
                    log::warn!(
                        "waveform inflight wait timed out for {source_path}; recomputing locally"
                    );
                } else {
                    // Computation finished: read from the cache
                    let mut cache = self
                        .waveform_cache_v2
                        .lock()
                        .unwrap_or_else(|e: std::sync::PoisonError<_>| e.into_inner());
                    if let Some(found) = cache.get(source_path) {
                        if let Some(handle) = self.app_handle.get() {
                            use tauri::Emitter;
                            let _ = handle.emit(
                                "waveform_analysis_progress",
                                serde_json::json!({
                                    "sourcePath": source_path,
                                    "progress": 1.0,
                                    "status": "cached",
                                }),
                            );
                        }
                        return Ok(found.clone());
                    }
                    // Edge case: the previous thread failed without caching; the guard below
                    // registers this thread as the new computer and it recomputes.
                }
            }
        }

        // RAII computer marker: inserted into inflight on construction, removed on Drop (incl.
        // panic unwind), waking all waiters.
        let _inflight_guard = WaveformInflightGuard::acquire(self, source_path);

        // -- 3. disk cache --
        let cache_dir = { self.waveform_cache_dir.lock_or_recover().clone() };

        let hfs_cache = hfspeaks_v2::HfsPeaksCache::new(cache_dir);
        let path = std::path::Path::new(source_path);

        // Try loading from disk
        if let Some(cached) = hfs_cache.try_load(path) {
            let cached: std::sync::Arc<hfspeaks_v2::HfsPeakFile> = std::sync::Arc::new(cached);
            {
                let mut cache = self
                    .waveform_cache_v2
                    .lock()
                    .unwrap_or_else(|e: std::sync::PoisonError<_>| e.into_inner());
                cache.insert(source_path, cached.clone());
            }
            // Disk cache hit: emit the cached status event
            if let Some(handle) = self.app_handle.get() {
                use tauri::Emitter;
                let _ = handle.emit(
                    "waveform_analysis_progress",
                    serde_json::json!({
                        "sourcePath": source_path,
                        "progress": 1.0,
                        "status": "cached",
                    }),
                );
            }
            // The inflight marker is removed by _inflight_guard's Drop, which notifies waiters
            return Ok(cached);
        }

        // -- 4. compute new peak data --
        // Emit the computing status event (progress 0)
        let source_path_owned = source_path.to_string();
        if let Some(handle) = self.app_handle.get() {
            use tauri::Emitter;
            let _ = handle.emit(
                "waveform_analysis_progress",
                serde_json::json!({
                    "sourcePath": &source_path_owned,
                    "progress": 0.0,
                    "status": "computing",
                }),
            );
        }

        // Build the progress callback: emit events through app_handle
        let app_handle_for_cb = self.app_handle.get().cloned();
        let source_path_for_cb = source_path_owned.clone();
        let progress_cb = move |progress: f32| {
            if let Some(ref handle) = app_handle_for_cb {
                use tauri::Emitter;
                let _ = handle.emit(
                    "waveform_analysis_progress",
                    serde_json::json!({
                        "sourcePath": &source_path_for_cb,
                        "progress": progress.clamp(0.0, 1.0),
                        "status": "computing",
                    }),
                );
            }
        };

        // Compute the peak data (with progress callback)
        let result = hfspeaks_v2::compute_mipmap_peaks_with_progress(path, Some(progress_cb));

        // On failure remove the inflight marker and return the error
        let peaks = match result {
            Ok(p) => p,
            Err(e) => {
                // A terminal event must be emitted: the frontend hides the "analysing waveform"
                // state on done/failed, so a missing/unreadable file would leave the hint stuck.
                if let Some(handle) = self.app_handle.get() {
                    use tauri::Emitter;
                    let _ = handle.emit(
                        "waveform_analysis_progress",
                        serde_json::json!({
                            "sourcePath": &source_path_owned,
                            "progress": 1.0,
                            "status": "failed",
                            "error": e,
                        }),
                    );
                }
                // The inflight marker is removed by _inflight_guard's Drop, which notifies waiters
                return Err(e);
            }
        };

        // Save to the disk cache
        if let Err(e) = hfs_cache.save(path, &peaks) {
            log::error!("Warning: failed to save v2 peaks cache: {}", e);
        }

        // Emit the done status event
        if let Some(handle) = self.app_handle.get() {
            use tauri::Emitter;
            let _ = handle.emit(
                "waveform_analysis_progress",
                serde_json::json!({
                    "sourcePath": &source_path_owned,
                    "progress": 1.0,
                    "status": "done",
                }),
            );
        }

        let peaks = std::sync::Arc::new(peaks);
        {
            let mut cache = self
                .waveform_cache_v2
                .lock()
                .unwrap_or_else(|e: std::sync::PoisonError<_>| e.into_inner());
            cache.insert(source_path, peaks.clone());
        }
        // Remove the inflight marker and notify waiters (done by _inflight_guard's Drop)
        Ok(peaks)
    }

    /// Helper: removes source_path from the inflight set and notifies all waiters
    fn remove_waveform_inflight(&self, source_path: &str) {
        let mut inflight = self.waveform_inflight.lock_or_recover();
        inflight.remove(source_path);
        self.waveform_inflight_cv.notify_all();
    }

    /// Reads the UI settings (in-process cache; disk read + JSON parse only while uncached).
    pub fn ui_settings_snapshot(&self) -> std::sync::Arc<config::UiSettings> {
        if let Some(cached) = self.cached_ui_settings.read_or_recover().as_ref() {
            return cached.clone();
        }
        let mut settings = if let Some(dir) = self.config_dir.get() {
            config::load_ui_settings(dir)
        } else {
            config::UiSettings::default()
        };
        settings.normalize_ripple_mode();
        settings.normalize_split_transition();
        settings.normalize_time_display();
        let arc = std::sync::Arc::new(settings);
        *self.cached_ui_settings.write_or_recover() = Some(arc.clone());
        arc
    }

    /// Refreshes the in-process cache (called by get_ui_settings / save_ui_settings).
    pub fn store_ui_settings_cache(&self, settings: &config::UiSettings) {
        *self.cached_ui_settings.write_or_recover() = Some(std::sync::Arc::new(settings.clone()));
    }

    pub fn project_meta_payload(&self) -> ProjectMetaPayload {
        let p = self.project.lock_or_recover().clone();
        ProjectMetaPayload {
            name: p.name,
            path: p
                .path
                .as_deref()
                .map(crate::mcp::path_safety::display_path_str),
            dirty: p.dirty,
            recent: p
                .recent
                .iter()
                .map(|path| crate::mcp::path_safety::display_path_str(path))
                .collect(),
            notes_markdown: p.notes_markdown,
            base_scale: p.base_scale,
            use_custom_scale: p.use_custom_scale,
            custom_scale: p.custom_scale,
            beats_per_bar: p.beats_per_bar,
            time_signature_denominator: p.time_signature_denominator,
            grid_size: p.grid_size,
            stretch_algorithm_override: p.stretch_algorithm_override,
            hifigan_mel_stretch_override: p.hifigan_mel_stretch_override,
            save_undo_history: p.save_undo_history,
        }
    }

    /// Sets the project-level "write UNDO data on save" switch. Project data: marks dirty (and
    /// refreshes the window title on first dirty) but takes no undo checkpoint (not timeline
    /// content). Returns the updated project metadata for the frontend.
    pub fn set_project_save_undo_history(&self, enabled: bool) -> ProjectMetaPayload {
        let changed = {
            let mut p = self.project.lock_or_recover();
            if p.save_undo_history == enabled {
                false
            } else {
                p.save_undo_history = enabled;
                true
            }
        };
        if changed {
            self.mark_project_dirty_and_retitle();
        }
        self.project_meta_payload()
    }

    /// Takes an undo checkpoint (registers the current timeline state as the new state after step
    /// N). Call it **before modifying the timeline**: `snapshot` is the live timeline before the
    /// operation. One checkpoint per user operation (batches wrapped by `begin_undo_group`
    /// checkpoint only at the group start, see `suppress_checkpoints`).
    pub fn checkpoint_timeline(&self, snapshot: &TimelineState, op: HistoryOp) {
        self.push_checkpoint(snapshot, op.key().to_string());
    }

    /// Checkpoint with explicit provenance (used by MCP/agent edits so the UI
    /// can show who made the step and never mistake a generic batch label).
    pub fn checkpoint_timeline_with_source(
        &self,
        snapshot: &TimelineState,
        op: HistoryOp,
        source: hifishifter_kernel::state::HistorySource,
        detail_label: Option<String>,
    ) {
        self.push_checkpoint_with_source(
            snapshot,
            op.key().to_string(),
            source,
            detail_label,
            None,
        );
    }

    /// Current notes content (reader of `ProjectState.notes_markdown`).
    fn current_notes_markdown(&self) -> Option<String> {
        Some(self.current_notes_value())
    }

    /// Reads the current notes content (empty becomes an empty string).
    pub(crate) fn current_notes_value(&self) -> String {
        let p = self.project.lock_or_recover();
        p.notes_markdown.clone()
    }

    /// Writes the notes content (history untouched; used by the jump path to restore).
    fn apply_notes_markdown(&self, markdown: String) {
        let mut p = self.project.lock_or_recover();
        p.notes_markdown = markdown;
    }

    // -- notes attachments --

    /// Snapshot of the attachment registry.
    pub fn notebook_assets_snapshot(&self) -> notebook_assets::NotebookAssetMap {
        self.project.lock_or_recover().notebook_assets.clone()
    }

    /// Attachment ids still referenced: **current body union the bodies of all history records**.
    /// History must be included: undo/redo swaps in earlier bodies, and cleaning by the current
    /// body alone would blank images after an undo. History records already store each step's notes
    /// (see `HistoryRecord.notes_markdown`).
    pub fn notebook_referenced_ids(&self) -> std::collections::HashSet<String> {
        let mut ids = notebook_assets::referenced_asset_ids(&self.current_notes_value());
        {
            let h = self.timeline_history.lock_or_recover();
            for record in &h.records {
                if let Some(markdown) = &record.notes_markdown {
                    ids.extend(notebook_assets::referenced_asset_ids(markdown));
                }
            }
        }
        ids
    }

    /// Attachment tidy-up on save: removes unreferenced entries from the registry and returns the
    /// count. Bytes are embedded, so this no longer touches disk.
    pub fn prune_notebook_assets(&self) -> usize {
        let keep = self.notebook_referenced_ids();
        let mut p = self.project.lock_or_recover();
        notebook_assets::prune_unreferenced(&mut p.notebook_assets, &keep)
    }

    /// Clears the notes attachments (called when creating a new project).
    pub fn reset_notebook_assets(&self) {
        let mut p = self.project.lock_or_recover();
        p.notebook_assets.clear();
    }

    /// Shared checkpoint implementation: changes unrelated to notes (most operations).
    fn push_checkpoint(&self, snapshot: &TimelineState, label: String) {
        self.push_checkpoint_with_notes(snapshot, label, None);
    }

    /// Shared checkpoint implementation (`op` is a language-neutral operation key, see HistoryOp).
    /// `notes_markdown`: `Some(..)` is the notes content **before this operation**, i.e. the notes
    /// of the state (state N) being checkpointed, so it is stored on the **old record**; `None`
    /// means "fill with the live value" (most non-notes operations).
    fn push_checkpoint_with_notes(
        &self,
        snapshot: &TimelineState,
        label: String,
        notes_markdown: Option<String>,
    ) {
        self.push_checkpoint_with_source(
            snapshot,
            label,
            hifishifter_kernel::state::HistorySource::Human,
            None,
            notes_markdown,
        );
    }

    fn push_checkpoint_with_source(
        &self,
        snapshot: &TimelineState,
        label: String,
        source: hifishifter_kernel::state::HistorySource,
        detail_label: Option<String>,
        notes_markdown: Option<String>,
    ) {
        // When suppress_checkpoints is active (inside an undo group),
        // skip pushing to the undo stack so multiple operations become
        // a single undo entry.
        if self
            .suppress_checkpoints
            .load(std::sync::atomic::Ordering::Acquire)
        {
            self.mark_project_dirty_and_retitle();
            return;
        }
        {
            let mut h = self.timeline_history.lock_or_recover();
            let mut supplied_notes = notes_markdown;
            hifishifter_kernel::editor::history::checkpoint_with_source(
                &mut h,
                snapshot,
                label,
                source,
                detail_label,
                || {
                    supplied_notes
                        .take()
                        .or_else(|| self.current_notes_markdown())
                },
            );
        }

        self.bump_timeline_version();
        // History change broadcast: refreshes the frontend history window and undo/redo state.
        self.emit_history_state();
        self.mark_project_dirty_and_retitle();
    }

    /// Marks the project modified and updates the window title (adds `*`) on first dirty.
    pub(crate) fn mark_project_dirty_and_retitle(&self) {
        let (name, was_clean) = {
            let mut p = self.project.lock_or_recover();
            let was_clean = !p.dirty;
            p.dirty = true;
            (p.name.clone(), was_clean)
        };
        if was_clean {
            if let Some(handle) = self.app_handle.get() {
                use tauri::Manager;
                if let Some(win) = handle.get_webview_window("main") {
                    let title = format!("HiFiShifter - {}*", name);
                    let _ = win.set_title(&title);
                }
            }
        }
    }

    /// A boundary-only undo step must not invalidate any audio/curve generation.
    pub(crate) fn checkpoint_block_layout(&self, snapshot: &TimelineState) {
        if !self
            .suppress_checkpoints
            .load(std::sync::atomic::Ordering::Acquire)
        {
            hifishifter_kernel::editor::history::checkpoint(
                &mut self.timeline_history.lock_or_recover(),
                snapshot,
                HistoryOp::ParamBlockEdit.key().into(),
                || self.current_notes_markdown(),
            );
            self.emit_history_state();
        }
    }

    pub fn clear_history(&self) {
        {
            let mut h = self.timeline_history.lock_or_recover();
            h.records.clear();
            h.position = 0;
            h.started_at_ms = now_unix_ms();
        }
        // New / opened project: history cleared, broadcast the new history.
        self.emit_history_state();
    }

    /// Current undo/redo step counts (authority for undo/redo availability).
    pub fn history_depths(&self) -> (usize, usize) {
        let h = self.timeline_history.lock_or_recover();
        history_depths_of(&h)
    }

    /// Whether the current position is an **unclosed** step (`state: None` = snapshot to be filled
    /// at the next checkpoint). `checkpoint:false` means "merge into the previous step"; with no
    /// such step it would silently change the timeline with nothing to undo, so callers reject
    /// (see `set_clips_state_bulk`).
    pub fn history_step_is_open(&self) -> bool {
        let h = self.timeline_history.lock_or_recover();
        h.records
            .get(h.position)
            .is_some_and(|record| record.state.is_none())
    }

    /// Current history position (= number of applied steps).
    pub fn history_position(&self) -> usize {
        let h = self.timeline_history.lock_or_recover();
        h.position
    }

    /// History payload: current position + state chain (each entry carries only a
    /// language-neutral key and a time). When history is empty (no edits yet) an "initial state"
    /// row is added so the window always has content.
    pub fn history_state_json(&self) -> serde_json::Value {
        let h = self.timeline_history.lock_or_recover();
        let (undo_depth, redo_depth) = history_depths_of(&h);
        let can_undo_agent = h.position > 0
            && h.records.get(h.position - 1).is_some_and(|record| {
                record.source == hifishifter_kernel::state::HistorySource::Agent
            });
        let can_redo_agent = h
            .records
            .get(h.position + 1)
            .is_some_and(|record| record.source == hifishifter_kernel::state::HistorySource::Agent);
        // With started_at_ms == 0 (history never cleared nor checkpointed since start) use the
        // current time, so the initial row does not show 1970.
        let started_at_ms = if h.started_at_ms == 0 {
            now_unix_ms()
        } else {
            h.started_at_ms
        };
        let records: Vec<serde_json::Value> = if h.records.is_empty() {
            vec![
                serde_json::json!({ "label": null, "atMs": started_at_ms, "source": "human", "detailLabel": null }),
            ]
        } else {
            h.records
                .iter()
                .map(|record| {
                    serde_json::json!({
                        "label": record.label,
                        "atMs": record.at_ms,
                        "source": record.source.as_str(),
                        "detailLabel": record.detail_label,
                    })
                })
                .collect()
        };
        serde_json::json!({
            "ok": true,
            "position": h.position,
            "undoDepth": undo_depth,
            "redoDepth": redo_depth,
            "canUndoAgent": can_undo_agent,
            "canRedoAgent": can_redo_agent,
            "scope": "session",
            "records": records,
        })
    }

    /// Broadcasts the history and undo/redo availability to the frontend. Called after
    /// checkpoint, history clear, undo/redo and jump, so no extra polling is needed.
    pub fn emit_history_state(&self) {
        let Some(handle) = self.app_handle.get() else {
            return;
        };
        use tauri::Emitter;
        let _ = handle.emit("history_state", self.history_state_json());
    }

    /// Begin an undo group: push the current state once and suppress further checkpoints.
    ///
    /// `label` is a language-neutral key given by the caller (localized by the frontend), so batch
    /// imports etc. can name the group more precisely; default HistoryOp::Batch.
    pub fn begin_undo_group(&self, label: Option<String>) -> TimelineStatePayload {
        // Diagnose an unclosed previous group: `begin`/`end` are two IPCs and a frontend error in
        // between misses `end`, leaving suppress true and edits without checkpoints. The
        // defensive reopen below self-heals, but silent healing would hide the defect: warn.
        if self
            .suppress_checkpoints
            .load(std::sync::atomic::Ordering::Acquire)
        {
            log::warn!("[undo] begin_undo_group while a previous group never ended");
        }
        let tl = self.timeline.lock_or_recover();
        // Force a checkpoint even if suppress was already active (defensive)
        self.suppress_checkpoints
            .store(false, std::sync::atomic::Ordering::Release);
        self.push_checkpoint(
            &tl,
            label.unwrap_or_else(|| HistoryOp::Batch.key().to_string()),
        );
        self.suppress_checkpoints
            .store(true, std::sync::atomic::Ordering::Release);
        let mut payload = self.timeline_payload(&tl);
        payload.project = Some(self.project_meta_payload());
        let (undo_depth, redo_depth) = self.history_depths();
        payload.undo_depth = Some(undo_depth);
        payload.redo_depth = Some(redo_depth);
        payload
    }

    /// End the undo group: re-enable checkpoints.
    pub fn end_undo_group(&self) -> serde_json::Value {
        // End without begin (duplicate end / replayed packet): harmless, but the pairing is off.
        if !self
            .suppress_checkpoints
            .swap(false, std::sync::atomic::Ordering::AcqRel)
        {
            log::warn!("[undo] end_undo_group without an open group");
        }
        serde_json::json!({ "ok": true })
    }

    /// Writes the notes content, keeping exactly **one** "edit notes" step on the undo stack.
    ///
    /// Merge rule (structural, independent of time): when the history frontier step's key is
    /// "edit notes", the write **merges into that step** (no new checkpoint, only
    /// `ProjectState.notes_markdown` is updated); the step settles only when another operation
    /// intervenes or a history jump leaves the frontier. Notes are not on the timeline, so this
    /// does **not** invalidate the audio / synthesis layer. See the design notes (no time window).
    pub fn set_notes_markdown(&self, markdown: String) {
        // Decide "is the frontier already a notes step" before checkpointing: `push_checkpoint_*`
        // appends a new record and the answer would be lost.
        let merged_into_existing = self.history_top_is_notes_edit();
        if !merged_into_existing {
            let before = self.current_notes_markdown();
            let tl = self.timeline.lock_or_recover();
            self.push_checkpoint_with_notes(&tl, HistoryOp::EditNotes.key().to_string(), before);
        }
        let mut p = self.project.lock_or_recover();
        if p.notes_markdown != markdown {
            p.notes_markdown = markdown;
            p.dirty = true;
        }
        // The section gate is one-shot: consumed whether or not a new step was started.
        p.notes_history_sealed = false;
        drop(p);
        self.emit_history_state();
    }

    /// Closes the notes "structural merge" window: the next write must start a new undo step. The
    /// backend merges continuous writes into the frontier step by default; a rich-text editor has
    /// its own undo stack but still needs an explicit "this section ends here" signal (view-mode
    /// switch, blur, panel close, before save).
    pub fn seal_notes_history(&self) {
        {
            let mut p = self.project.lock_or_recover();
            p.notes_history_sealed = true;
        }
        self.emit_history_state();
    }

    /// Whether the history frontier step is "edit notes": true only when that step **is the
    /// current position** and its label matches. False for empty history, an initial-state
    /// frontier, a jump away, or a set section gate (which is how "start a new step" works).
    fn history_top_is_notes_edit(&self) -> bool {
        if self.project.lock_or_recover().notes_history_sealed {
            return false;
        }
        let h = self.timeline_history.lock_or_recover();
        h.records
            .get(h.position)
            .and_then(|record| record.label.as_deref())
            == Some(HistoryOp::EditNotes.key())
    }

    /// Undoes one step (jumps to before the current position).
    pub fn undo_timeline(&self) -> TimelineStatePayload {
        let target = self.history_position().saturating_sub(1);
        self.set_history_position(target, HistoryJumpIntent::Undo)
    }

    /// Redoes one step (jumps to after the current position).
    pub fn redo_timeline(&self) -> TimelineStatePayload {
        let target = self.history_position().saturating_add(1);
        self.set_history_position(target, HistoryJumpIntent::Redo)
    }

    /// Registers the selection change of an "edge stretch" step (applies to **the current step**).
    /// The frontend calls it after the curve write-back succeeded, when the new step is already
    /// appended and `position` points at it. Only `ParamCurve` steps are accepted; when the
    /// write-back was suppressed (`suppress_checkpoints`, e.g. inside an undo group) the current
    /// position may be an unrelated step, so registration is **refused** rather than hanging the
    /// snapshot on it (undoing that step would change the user's selection oddly).
    ///
    /// Both arguments are **frame-based** selections: each item `[startFrame, frameCount]`
    /// (half-open). Returns `ok = false` + `reason` when not registered (step mismatch); the
    /// frontend need not retry, as no undoable step was produced.
    pub fn record_param_selection_step(
        &self,
        before: Vec<[f32; 2]>,
        after: Vec<[f32; 2]>,
    ) -> serde_json::Value {
        let mut h = self.timeline_history.lock_or_recover();
        let position = h.position;
        let Some(record) = h.records.get_mut(position) else {
            return serde_json::json!({ "ok": false, "reason": "no-step" });
        };
        if record.label.as_deref() != Some(HistoryOp::ParamCurve.key()) {
            return serde_json::json!({ "ok": false, "reason": "step-is-not-param-curve" });
        }
        // Normalize: drop non-finite values and round frame numbers / counts (selection unit is
        // integer frames, see `ParamSelectionStep`); pins the invariant on the write side.
        let filtered = |ranges: Vec<[f32; 2]>| -> Vec<[f32; 2]> {
            ranges
                .into_iter()
                .filter(|r| r[0].is_finite() && r[1].is_finite())
                .map(|r| [r[0].round(), r[1].max(0.0).round()])
                .collect()
        };
        record.param_selection = Some(ParamSelectionStep {
            before: filtered(before),
            after: filtered(after),
        });
        serde_json::json!({ "ok": true })
    }

    /// Jumps to the `target`-th history state (shared entry of history-window double click, undo
    /// and redo). Out of range or no movement returns `ok = false`: the frontend applies no
    /// snapshot (zero UI change, like undo/redo on an empty stack) while the payload still carries
    /// the authoritative history so a stale mirror can be corrected. `intent` decides which side's
    /// selection snapshot is returned (see `param_selection_restore_for`).
    pub fn set_history_position(
        &self,
        target: usize,
        intent: HistoryJumpIntent,
    ) -> TimelineStatePayload {
        self.set_history_position_guarded(target, intent, None).0
    }

    /// MCP validates its revision while holding the same timeline lock used by GUI edits.
    pub(crate) fn set_history_position_guarded(
        &self,
        target: usize,
        intent: HistoryJumpIntent,
        expected: Option<(&str, &str)>,
    ) -> (
        TimelineStatePayload,
        hifishifter_editor_service::host::HistoryJumpOutcome,
    ) {
        let mut tl = self.timeline.lock_or_recover();
        if expected.is_some_and(|(revision, instance)| {
            crate::mcp::revision_for_history(self, &tl, instance) != revision
        }) {
            let (revision, instance) = expected.expect("expected revision checked above");
            let current = crate::mcp::revision_for_history(self, &tl, instance);
            let mut payload = tl.to_payload();
            payload.ok = false;
            return (
                payload,
                hifishifter_editor_service::host::HistoryJumpOutcome::RevisionConflict {
                    expected: revision.to_string(),
                    current,
                },
            );
        }
        let mut h = self.timeline_history.lock_or_recover();
        if target >= h.records.len() || target == h.position {
            let (undo_depth, redo_depth) = history_depths_of(&h);
            let history_empty = h.records.is_empty();
            drop(h);
            let mut payload = self.timeline_payload(&tl);
            payload.project = Some(self.project_meta_payload());
            payload.ok = false;
            payload.undo_depth = Some(undo_depth);
            payload.redo_depth = Some(redo_depth);
            let outcome = if history_empty {
                hifishifter_editor_service::host::HistoryJumpOutcome::Empty
            } else {
                hifishifter_editor_service::host::HistoryJumpOutcome::InvalidPosition
            };
            return (payload, outcome);
        }
        // Leaving the current position: fill its snapshot from the live timeline (for jump-back).
        let current_position = h.position;
        if let Some(current) = h.records.get_mut(current_position) {
            current.state = Some(tl.clone());
            // If the current position does not know its notes yet, the live value is its value, so
            // later jumps back to this step restore the notes correctly.
            if current.notes_markdown.is_none() {
                current.notes_markdown = Some(self.current_notes_value());
            }
        }
        let Some(mut next_state) = h.records.get(target).and_then(|r| r.state.clone()) else {
            // The target record is not filled (in theory unreachable: non-current records are
            // filled on leaving). Stay put rather than apply an incomplete state.
            let (undo_depth, redo_depth) = history_depths_of(&h);
            drop(h);
            let mut payload = self.timeline_payload(&tl);
            payload.project = Some(self.project_meta_payload());
            payload.ok = false;
            payload.undo_depth = Some(undo_depth);
            payload.redo_depth = Some(redo_depth);
            return (
                payload,
                hifishifter_editor_service::host::HistoryJumpOutcome::SnapshotMissing,
            );
        };
        /*
         * 【撤销不得删除分析结果】音节分析是素材派生物，不是用户意图 —— 它按
         * 设计不进撤销栈（见 `commands::syllable::commit_analysis_metadata`）。
         * 但历史快照存的是整份 `TimelineState`，其中包含
         * `clip.takes[].syllable_analysis`，也就是块的全部源域来源。于是一次
         * 跨过"分析完成点"的撤销会把分析一起回退：`compose` 找不到任何
         * source span，该 Clip 的 base 块整片消失，而前端已记下"这条 Clip 分析
         * 过了"，不会自己补回来。
         */
        carry_analysis_forward(&tl, &mut next_state, tl.frame_period_ms());
        // Undo restores content, but transport revisions must remain monotonic.
        /*
         * 【必须取两侧根集合的并集】旧实现只遍历"当前在线编辑集非空"的根：
         * - 当前为空、目标非空（撤销一次“删除全部块”）时，目标根的 revision
         *   不会被抬高，前端单调闸会把回包当成陈旧数据丢掉，重做看起来没反应；
         * - 当前非空、目标为空时，目标根也不会被抬高。
         * 只要任一侧存在这个根，就要把 revision 抬到两侧最大值 +1。
         */
        let roots: std::collections::BTreeSet<String> = tl
            .params_by_root_track
            .keys()
            .chain(next_state.params_by_root_track.keys())
            .cloned()
            .collect();
        for root in roots.iter() {
            if !next_state.tracks.iter().any(|track| track.id == *root) {
                continue;
            }
            let target_rev = next_state
                .params_by_root_track
                .get(root)
                .map(|params| params.param_block_edits.revision)
                .unwrap_or(0);
            let live_rev = tl
                .params_by_root_track
                .get(root)
                .map(|params| params.param_block_edits.revision)
                .unwrap_or(0);
            let entry = next_state
                .params_by_root_track
                .entry(root.clone())
                .or_default();
            entry.param_block_edits.revision = entry
                .param_block_edits
                .revision
                .max(target_rev)
                .max(live_rev)
                .saturating_add(1);
        }
        /*
         * 【派生缓存不得随快照恢复】`param_block_view` 是纯派生缓存，只对产生
         * 它的那一刻有效。上面的循环只覆盖"在线编辑集非空且轨道还在"的根，
         * 其余根会把快照里那份过期视图原样带回来 —— 撤销之后前端就照着旧几何
         * 画块。缓存一律清空，让下一次读取重新合成。
         */
        for params in next_state.params_by_root_track.values_mut() {
            params.param_block_view = None;
        }
        let layout_only =
            hifishifter_kernel::param_blocks::timeline_equal_except_blocks(&tl, &next_state);
        let scale_before = tl.render_scale_signature();
        *tl = next_state;
        h.position = target;
        // Notes: restoring the target record's snapshot also restores the notes it recorded
        // (HistoryRecord.notes_markdown is filled lazily on leaving each step). Per-step records
        // let undo/redo across a notes edit return to that step's content.
        let target_notes = h.records.get(target).and_then(|r| r.notes_markdown.clone());
        if let Some(notes) = target_notes.clone() {
            self.apply_notes_markdown(notes);
        }
        // Selection (only "edge stretch" steps): same pattern as notes, the record carries it back
        // and the frontend just applies it. `None` = unrelated to selection, do not touch it.
        let param_selection_restore = param_selection_restore_for(&h, target, intent);
        let (undo_depth, redo_depth) = history_depths_of(&h);
        drop(h);
        if !layout_only {
            self.bump_timeline_version();
        }
        self.emit_history_state();
        // A restored snapshot may change a clip's active take: the hnsep cache key holds only
        // clip_id + sample rate + sample count, so equal-length Takes would hit each other's
        // harmonic/noise stems (breath crosstalk). Undo/redo is rare, so clear it wholesale, as
        // the set_clip_active_take command path does.
        if !layout_only {
            hifishifter_kernel::hnsep_onnx::clear_separation_cache();
        }
        // A restored snapshot may carry a Tempo Map initial point (project baseline record): sync
        // project BPM / time signature / scale so they do not diverge from the Tempo Map.
        {
            let mut p = self.project.lock_or_recover();
            self.sync_project_record_from_tempo_map(&mut tl, &mut p);
        }
        if !layout_only {
            self.audio_engine.update_timeline(tl.clone());
        }
        self.invalidate_render_caches_if_scale_changed(&tl, &scale_before);
        let mut payload = self.timeline_payload(&tl);
        payload.project = Some(self.project_meta_payload());
        payload.undo_depth = Some(undo_depth);
        payload.redo_depth = Some(redo_depth);
        // Back to the frontend: that step's notes if a notes edit was crossed, else None.
        payload.notes_markdown = target_notes;
        payload.param_selection_restore = param_selection_restore;
        (
            payload,
            hifishifter_editor_service::host::HistoryJumpOutcome::Applied {
                revision: String::new(),
            },
        )
    }

    /// When the effective scale changes, invalidates all render caches and triggers a background
    /// render if background pre-render is on (same as editing the Tempo Map directly; snapshots
    /// restored by undo/redo come through here too; the engine's clip diff misses the Tempo Map).
    fn invalidate_render_caches_if_scale_changed(&self, tl: &TimelineState, scale_before: &str) {
        let scale_after = tl.render_scale_signature();
        if scale_before == scale_after {
            return;
        }
        for clip in &tl.clips {
            hifishifter_kernel::synth_clip_cache::invalidate_clip_all_caches(&clip.id);
        }
        if let Some(handle) = self.app_handle.get() {
            let _ = crate::render_scheduler::request_render(handle);
        }
    }

    /// Syncs the project baseline record (BPM / time signature / scale) from the Tempo Map's
    /// initial point (same bidirectional convention as `set_timeline_tempo_map`). Must also run
    /// after undo/redo restores a snapshot, or the project record and Tempo Map diverge for good
    /// (e.g. the old scale after undoing a scale edit). Writes and marks dirty only on a change.
    pub fn sync_project_record_from_tempo_map(&self, tl: &mut TimelineState, p: &mut ProjectState) {
        let Some(first) = tl
            .tempo_map
            .as_ref()
            .and_then(|points| points.first())
            .cloned()
        else {
            return;
        };
        let mut changed = false;

        let bpm = first.bpm.clamp(10.0, 960.0);
        if (tl.bpm - bpm).abs() > 1e-9 {
            tl.bpm = bpm;
            changed = true;
        }
        let beats = first.numerator.unwrap_or(4).clamp(1, 32);
        if p.beats_per_bar != beats {
            p.beats_per_bar = beats;
            changed = true;
        }
        let denominator = match first.denominator {
            Some(d) if matches!(d, 1 | 2 | 4 | 8 | 16 | 32) => d,
            _ => p.time_signature_denominator,
        };
        if p.time_signature_denominator != denominator {
            p.time_signature_denominator = denominator;
            changed = true;
        }

        if let Some(scale) = first.scale.as_ref() {
            if let Some(key) = scale.key.as_deref() {
                if p.base_scale != key || p.use_custom_scale {
                    p.base_scale = key.to_string();
                    p.use_custom_scale = false;
                    p.custom_scale = None;
                    changed = true;
                }
                if let Some(notes) = scale_notes_for_key(key) {
                    tl.project_scale_notes = notes;
                }
            } else if let Some(notes) = scale.notes.as_ref() {
                let mut normalized: Vec<u8> = notes.iter().map(|n| n % 12).collect();
                normalized.sort_unstable();
                normalized.dedup();
                if !normalized.is_empty() {
                    let name = scale
                        .name
                        .clone()
                        .filter(|n| !n.trim().is_empty())
                        .unwrap_or_else(|| "Custom Scale".to_string());
                    let same = p.use_custom_scale
                        && p.custom_scale.as_ref().map(|c| (&c.name, &c.notes))
                            == Some((&name, &normalized));
                    if !same {
                        p.custom_scale = Some(hifishifter_kernel::project::CustomScale {
                            id: p
                                .custom_scale
                                .as_ref()
                                .map(|c| c.id.clone())
                                .unwrap_or_else(|| new_id("cs")),
                            name,
                            notes: normalized.clone(),
                        });
                        p.use_custom_scale = true;
                        changed = true;
                    }
                    tl.project_scale_notes = normalized;
                }
            }
        }
        if changed {
            p.dirty = true;
        }
    }
}

impl AppState {
    pub fn runtime_info(&self) -> RuntimeInfoPayload {
        let rt = self.runtime.lock_or_recover();
        let pb = self.audio_engine.snapshot_state();

        // Report the execution provider the live vocoder session actually runs
        // on.  This used to be a compile-time constant, so the menu claimed
        // "GPU (CoreML)" even when every session had fallen back to CPU.
        let gpu_backend = hifishifter_kernel::nsf_hifigan_onnx::active_backend_name();

        RuntimeInfoPayload {
            ok: true,
            device: rt.device.clone(),
            model_loaded: rt.model_loaded,
            audio_loaded: rt.audio_loaded,
            has_synthesized: rt.has_synthesized,
            is_playing: Some(pb.is_playing),
            playback_target: pb.target.clone(),
            timeline: None,
            gpu_backend: gpu_backend.to_string(),
            build: hifishifter_kernel::build_info::about_payload("", env!("CARGO_PKG_VERSION")),
        }
    }

    pub fn model_config_ok(&self) -> ModelConfigPayload {
        ModelConfigPayload {
            ok: true,
            config: ModelConfig {
                audio_sample_rate: 44100,
                audio_num_mel_bins: 128,
                hop_size: 512,
                fmin: 40.0,
                fmax: 16000.0,
            },
        }
    }
}

/// Undo / redo must not delete analysis results: they are derived from the material, not user
/// intent. History snapshots hold the whole `TimelineState`, including
/// `clip.takes[].syllable_analysis` (the source of all blocks), while syllable analysis is **not
/// on the undo stack** (see `commands::syllable::commit_analysis_metadata`), so "record has no
/// analysis yet, live timeline does" would roll the analysis back with an undo. Before
/// overwriting, analysis still **belonging to the same material** is carried into the restored
/// snapshot, judged by `source_digest` (path / fingerprint / size / duration / sample rate /
/// frame period; no source window, so Slip / Trim keep it, only replacing the material
/// invalidates it, and undoing a replace never pastes new segments onto the old material).
fn carry_analysis_forward(
    live: &TimelineState,
    restored: &mut TimelineState,
    frame_period_ms: f64,
) {
    for clip in &mut restored.clips {
        let Some(live_clip) = live.clips.iter().find(|item| item.id == clip.id) else {
            continue;
        };
        let digest = hifishifter_kernel::param_blocks::source_digest(clip, frame_period_ms);
        for take in &mut clip.takes {
            let Some(live_take) = live_clip.takes.iter().find(|item| item.id == take.id) else {
                continue;
            };
            let Some(analysis) = live_take.syllable_analysis.clone() else {
                continue;
            };
            if analysis.source_digest != digest {
                continue;
            }
            take.syllable_analysis = Some(analysis);
            // Source of "restore GAME segments". It has no digest to verify, so it travels with
            // the **verified** analysis: lose it and it can never be restored.
            if take.game_block_baseline.is_none() {
                take.game_block_baseline = live_take.game_block_baseline.clone();
            }
        }
    }
}

#[cfg(test)]
mod tests;
