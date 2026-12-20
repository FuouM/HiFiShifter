//! Pitch analysis job scheduling: worker pool, generation, candidate gate and DYN panel roots.
//!
//! Design notes: docs/backend/hifishifter-kernel/pitch_analysis/clip_jobs.md

use super::batch_progress::global_batch_state;
use super::cache::{
    clip_pitch_key, file_exists_cached, global_cache, global_file_sig_cache, global_inflight,
    global_unproducible, is_unproducible, mark_unproducible, release_inflight,
    store_clip_pitch_cache, CachedClipPitch, ClipPitchKey,
};
use super::clip_analysis::analyze_clip_pitch_and_level_cancellable;
use crate::state::{Clip, TimelineState};
use crate::sync::MutexExt;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};

/// Maximum concurrency of the pitch analysis worker pool (bounded by the shared FCPE session lock).
const PITCH_ANALYSIS_WORKER_CAP: usize = 4;

// -- Analysis generation: lets in-flight analysis threads give up after a project switch --
// Cancellation is cooperative: threads compare the generation before the cache write and
// discard stale results (see the design notes page).
static PITCH_GENERATION: AtomicU64 = AtomicU64::new(0);

/// Bump the analysis generation: started threads drop their result at the next checkpoint.
pub fn bump_pitch_generation() -> u64 {
    PITCH_GENERATION.fetch_add(1, AtomicOrdering::AcqRel) + 1
}

/// Current analysis generation.
pub fn current_pitch_generation() -> u64 {
    PITCH_GENERATION.load(AtomicOrdering::Acquire)
}

/// Clear all process-level pitch analysis state; returns the bumped generation. Call when
/// creating/opening a project. Order matters: bump the generation first so in-flight threads
/// give up instead of writing old results back after the clear.
pub fn clear_pitch_analysis_state() -> u64 {
    let generation = bump_pitch_generation();

    if let Ok(mut cache) = global_cache().lock() {
        cache.clear();
    }
    if let Ok(mut set) = global_inflight().lock() {
        set.clear();
        set.shrink_to_fit();
    }
    if let Ok(mut set) = global_unproducible().lock() {
        set.clear();
        set.shrink_to_fit();
    }
    if let Ok(mut sig) = global_file_sig_cache().lock() {
        sig.clear();
        sig.shrink_to_fit();
    }
    global_batch_state().reset(0);

    generation
}

/// Submit analysis for cache-missing clips (pitch + level from one decode); completion sends
/// `EngineCommand::ClipPitchReady`. Deduplicated via `GLOBAL_CLIP_PITCH_INFLIGHT`; selection:
/// [`clip_is_analysis_candidate`].
pub fn schedule_clip_pitch_jobs(
    tl: &TimelineState,
    engine_tx: &mpsc::Sender<crate::engine_command::EngineCommand>,
    _out_rate: u32,
) {
    // The standalone app keeps the detached-worker behavior; the plugin uses the same
    // cancellable, joinable implementation below.
    drop(schedule_clip_pitch_jobs_scoped(
        tl,
        engine_tx,
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
    ));
}

/// Host-owned worker lifetime: session cancellation does not advance the global generation.
pub fn schedule_clip_pitch_jobs_scoped(
    tl: &TimelineState,
    engine_tx: &mpsc::Sender<crate::engine_command::EngineCommand>,
    cancelled: Arc<std::sync::atomic::AtomicBool>,
) -> Vec<std::thread::JoinHandle<()>> {
    // Trace level: per-clip detail; the summary below carries the round totals.
    log::trace!(
        "[pitch_clip] schedule_clip_pitch_jobs called, clips={}",
        tl.clips.len()
    );

    // No early return when FCPE is unavailable: the DYN level does not depend on the vocoder.
    let fcpe_available = crate::fcpe_onnx::is_available();

    use crate::pitch_analysis::PitchOrigAnalysisProgressEvent;

    // Collect snapshots of the clips to compute (no slow work under the lock).
    let frame_period_ms = 5.0f64;

    // -- Phase 1: collect all clips to analyze --
    struct PendingJob {
        clip: Clip,
        ck: ClipPitchKey,
        root_track_id: String,
        inflight_key: String,
    }

    let mut pending_jobs: Vec<PendingJob> = Vec::new();
    // Per-round outcome counters (see the summary at the end).
    let mut no_source = 0usize;
    let mut not_candidate = 0usize;
    let mut cached = 0usize;
    let mut inflight = 0usize;

    for clip in &tl.clips {
        // Skip invalid clips.
        let source_path = match clip.source_path.as_deref() {
            Some(p) if !p.is_empty() => p,
            _ => {
                log::trace!("[pitch_clip] clip '{}' skipped: no source_path", clip.id);
                no_source += 1;
                continue;
            }
        };

        // Selection: [`clip_is_analysis_candidate`] (the gate side uses the same function).
        {
            if !clip_is_analysis_candidate(tl, clip, fcpe_available) {
                log::trace!(
                    "[pitch_clip] clip '{}' is not an analysis candidate (compose / dyn / render gate)",
                    clip.id
                );
                not_candidate += 1;
                continue;
            }
        }

        // Try to build the key.
        let ck = match clip_pitch_key(clip, frame_period_ms) {
            Some(k) => k,
            None => continue,
        };

        // The file check must come after the key: the gate learns "proven unproducible" through
        // the key (see the design notes page).
        if !file_exists_cached(Path::new(source_path)) {
            log::trace!(
                "[pitch_clip] clip '{}' skipped: file not found: {}",
                clip.id,
                source_path
            );
            mark_unproducible(&ck.key);
            continue;
        }

        // Skip on a cache hit (keyed by content hash; clips of one source share the cache).
        {
            let cache = global_cache().lock_or_recover();
            if cache.contains_key(&ck.key) {
                log::trace!(
                    "[pitch_clip] clip '{}' ({}) cache HIT (shared key), skipping",
                    clip.name,
                    clip.id
                );
                cached += 1;
                continue;
            }
            log::trace!(
                "[pitch_clip] clip '{}' ({}) cache MISS, will analyze",
                clip.name,
                clip.id
            );
        }

        // inflight dedup: keyed by content hash, one analysis task per source file.
        let inflight_key = ck.key.clone();
        let should_spawn = {
            let mut set = global_inflight().lock_or_recover();
            if set.contains(&inflight_key) {
                log::trace!(
                    "[pitch_clip] clip '{}' ({}) already inflight, skipping",
                    clip.name,
                    clip.id
                );
                inflight += 1;
                false
            } else {
                set.insert(inflight_key.clone());
                true
            }
        };
        if !should_spawn {
            continue;
        }

        // Always analyze the original source PCM (no stretch_cache needed); trim/rate changes
        // are applied on demand at push/assembly time.

        let root_track_id = tl.resolve_root_track_id(&clip.track_id).unwrap_or_default();
        pending_jobs.push(PendingJob {
            clip: clip.clone(),
            ck,
            root_track_id,
            inflight_key,
        });
    }

    // One summary line per round instead of per-clip lines.
    crate::pass_summary!(
        "pitch_clip",
        clips = tl.clips.len(),
        pending = pending_jobs.len(),
        cached = cached,
        inflight = inflight,
        no_source = no_source,
        not_candidate = not_candidate,
    );
    if pending_jobs.is_empty() {
        return Vec::new();
    }

    // -- Phase 2: reset the global progress state and submit analysis tasks in batch --
    let total = pending_jobs.len() as u32;
    global_batch_state().reset(total);

    // Send the analysis-start event through the kernel's process-level sink
    // (`crate::events::events()`), which handles "is a host online" itself.
    let root_track_id = pending_jobs
        .first()
        .map(|j| j.root_track_id.clone())
        .unwrap_or_default();
    debug_eprintln!(
        "[pitch_clip] emitting pitch_orig_analysis_started for root_track_id='{}'",
        root_track_id
    );
    crate::events::events().emit(
        "pitch_orig_analysis_started",
        crate::pitch_analysis::PitchOrigAnalysisStartedEvent {
            root_track_id: root_track_id.clone(),
            key: String::new(),
        },
    );
    // Send the initial progress (0%, showing the first clip name).
    let first_clip_name = pending_jobs.first().map(|j| j.clip.name.clone());
    debug_eprintln!(
        "[pitch_clip] emitting initial progress 0/{}, first_clip={:?}",
        total,
        first_clip_name
    );
    crate::events::events().emit(
        "pitch_orig_analysis_progress",
        PitchOrigAnalysisProgressEvent {
            root_track_id,
            progress: 0.0,
            current_clip_name: first_clip_name,
            completed_clips: 0,
            total_clips: total,
        },
    );

    // All jobs share one timeline snapshot (per-job clones would copy every curve).
    let tl_shared = Arc::new(tl.clone());
    let generation = current_pitch_generation();

    // A fixed-size worker pool takes jobs from a shared queue; analysis serializes on
    // fcpe_onnx::SHARED_SESSION anyway, so the pool size only bounds the memory peak.
    let worker_count = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(2)
        .clamp(1, PITCH_ANALYSIS_WORKER_CAP);
    let job_queue = Arc::new(Mutex::new(std::collections::VecDeque::from(pending_jobs)));
    let mut workers = Vec::new();
    for _ in 0..worker_count {
        let queue = Arc::clone(&job_queue);
        let tx = engine_tx.clone();
        let tl_shared = Arc::clone(&tl_shared);

        let cancelled = cancelled.clone();
        workers.push(std::thread::spawn(move || loop {
            // Lock poisoning: continue with into_inner (pop_front is atomic).
            let job = queue.lock_or_recover().pop_front();
            let Some(job) = job else { break }; // queue empty: this worker exits
            run_pitch_analysis_job(
                &job,
                &tx,
                &tl_shared,
                generation,
                total,
                frame_period_ms,
                &cancelled,
            );
        }));
    }

    /// Full lifecycle of one analysis job: analyze, push progress, release inflight, write the
    /// cache, notify the engine. Events go through the kernel's process-level sink.
    fn run_pitch_analysis_job(
        job: &PendingJob,
        tx: &mpsc::Sender<crate::engine_command::EngineCommand>,
        tl_shared: &Arc<TimelineState>,
        generation: u64,
        total: u32,
        frame_period_ms: f64,
        scope_cancelled: &std::sync::atomic::AtomicBool,
    ) {
        use crate::pitch_analysis::PitchOrigAnalysisProgressEvent;

        // Progress: starting this clip (trace level; per-clip progress is not a warning).
        log::trace!(
            "[pitch_clip] thread: starting analysis for clip '{}'",
            job.clip.name
        );
        global_batch_state().set_current(Some(job.clip.name.clone()));

        // Cancel between chunks: exit early on a project switch to free the working set.
        let cancelled = || {
            scope_cancelled.load(AtomicOrdering::Acquire)
                || current_pitch_generation() != generation
        };
        if cancelled() {
            release_inflight(&job.inflight_key);
            return;
        }
        let analysis =
            analyze_clip_pitch_and_level_cancellable(&job.clip, frame_period_ms, &cancelled);

        // The project may have switched during analysis: the result belongs to the old project,
        // so do not write the cache or advance the old batch's progress.
        if cancelled() {
            log::debug!(
                "[pitch_clip] thread: discarding result for clip '{}' (generation changed)",
                job.clip.name
            );
            release_inflight(&job.inflight_key);
            return;
        }

        // Level (or pitch) alone is worth caching.
        let has_data = analysis
            .as_ref()
            .map(|a| !a.midi.is_empty() || !a.level.is_empty())
            .unwrap_or(false);

        // One clip done: update progress.
        let completed = global_batch_state().complete_one();
        global_batch_state().set_current(None);
        // Report F0 and level separately: `has_data` alone hides "FCPE unavailable, midi empty".
        let (midi_frames, level_frames) = analysis
            .as_ref()
            .map(|a| (a.midi.len(), a.level.len()))
            .unwrap_or((0, 0));
        // Invariant: both curves share one grid (a cache write cannot be rolled back).
        debug_assert!(
            analysis
                .as_ref()
                .is_none_or(|a| a.midi.is_empty() || a.midi.len() == a.level.len()),
            "f0 and level must share one frame grid (f0={midi_frames} level={level_frames})"
        );
        log::debug!(
            "[pitch_clip] thread: clip '{}' analysis done, has_data={}, f0_frames={}, \
             level_frames={}, completed={}/{}",
            job.clip.name,
            has_data,
            midi_frames,
            level_frames,
            completed,
            total
        );

        // Send the progress event (kernel process-level event sink, as above).
        let progress = if total == 0 {
            1.0
        } else {
            completed as f32 / total as f32
        };
        crate::events::events().emit(
            "pitch_orig_analysis_progress",
            PitchOrigAnalysisProgressEvent {
                root_track_id: job.root_track_id.clone(),
                progress: progress.clamp(0.0, 1.0),
                current_clip_name: None,
                completed_clips: completed,
                total_clips: total,
            },
        );

        // Release inflight only after the cache write (else another full analysis starts), and
        // re-check the generation before writing.
        if cancelled() {
            release_inflight(&job.inflight_key);
            log::debug!(
                "[pitch_clip] thread: skipping cache store for clip '{}' (generation changed)",
                job.clip.name
            );
            return;
        }

        if let Some(analysis) = analysis.filter(|_| has_data) {
            let cached = CachedClipPitch {
                key: job.ck.key.clone(),
                midi: analysis.midi,
                level: analysis.level,
            };
            store_clip_pitch_cache(cached);
            // Others may only reschedule after the cache write (see above).
            release_inflight(&job.inflight_key);
            // Tell the engine the cache is ready (snapshot rebuild): notify every clip that
            // shares this source file, found by content hash.
            let sharing_clip_ids: Vec<String> = tl_shared
                .clips
                .iter()
                .filter_map(|c| {
                    clip_pitch_key(c, frame_period_ms)
                        .filter(|other_ck| other_ck.key == job.ck.key)
                        .map(|_| c.id.clone())
                })
                .collect();
            log::trace!(
                "[pitch_clip] thread: notifying {} clip(s) sharing content key",
                sharing_clip_ids.len()
            );
            for cid in sharing_clip_ids {
                let _ =
                    tx.send(crate::engine_command::EngineCommand::ClipPitchReady { clip_id: cid });
            }
        } else {
            // Record "no data" in negative memory so the render gate stops waiting (see the
            // design notes page).
            mark_unproducible(&job.ck.key);
            // Inflight must still be released, or "unproducible" is never retried.
            release_inflight(&job.inflight_key);
            // WARN, rate-limited (one per 10 s plus a suppression count): it happens per clip.
            crate::log_limiter::emit_limited_key(
                log::Level::Warn,
                "pitch_clip.unproducible",
                format_args!(
                    "[pitch_clip] clip '{}' produced no analysis data; the render gate will stop \
                     waiting for its original pitch line",
                    job.clip.name
                ),
            );
        }

        // After all clips finish, reset the global progress state.
        if completed >= total {
            log::debug!(
                "[pitch_clip] thread: all {} clips done, resetting batch state",
                total
            );
            global_batch_state().reset(0);
        }
    }
    workers
}

/// Whether the root track group needs **DYN baseline** analysis: the `dyn` curve has real
/// targets, or the dynamics panel is open (see `dyn_panel_open_roots`). Deliberately ignores
/// `compose_enabled` (mix-level parameter).
pub fn dyn_needs_level_analysis(tl: &TimelineState, root_track_id: &str) -> bool {
    if let Some(entry) = tl.params_by_root_track.get(root_track_id) {
        let drawn = entry
            .extra_curves
            .get(crate::renderer::common_params::DYN_PARAM_ID)
            .map(|curve| curve.iter().any(|&v| v >= 0.0))
            .unwrap_or(false);
        if drawn {
            return true;
        }
    }
    // Read-and-release: never re-take the same lock while holding it (not reentrant).
    let panel_open = match dyn_panel_open_roots().lock() {
        Ok(roots) => roots.contains(root_track_id),
        Err(e) => e.into_inner().contains(root_track_id),
    };
    if panel_open {
        return true;
    }
    false
}

/// Root tracks whose "dynamics" panel the frontend has open (registered while open).
pub fn dyn_panel_open_roots() -> &'static std::sync::Mutex<std::collections::HashSet<String>> {
    static ROOTS: OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> = OnceLock::new();
    ROOTS.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()))
}

/// Whether this clip is **selected for analysis**: the single predicate shared by the scheduler
/// and the render gate (Compose on, DYN needed, or needed by the render gate; and data must be
/// producible). `fcpe_available` is a parameter so the "no FCPE" branch is testable.
pub fn clip_is_analysis_candidate(
    tl: &TimelineState,
    clip: &crate::state::Clip,
    fcpe_available: bool,
) -> bool {
    let root_id = tl.resolve_root_track_id(&clip.track_id).unwrap_or_default();
    let root_track = tl.tracks.iter().find(|t| t.id == root_id);
    let compose_enabled = root_track.map(|t| t.compose_enabled).unwrap_or(false);
    let dyn_needed = dyn_needs_level_analysis(tl, &root_id);
    let render_gate_open =
        crate::pitch_editing::does_clip_need_processor_render(tl, clip, clip.start_sec);
    (compose_enabled || dyn_needed || render_gate_open) && (fcpe_available || dyn_needed)
}

/// Whether this clip's original line **can still be produced** (waiting can still yield a
/// result). [`clip_is_analysis_candidate`] is static; this also subtracts keys that cannot be
/// built and content proven unproducible (`cache::global_unproducible`); the gate then lets
/// rendering pass (fallback: [`crate::pitch_editing::PitchCurvesSnapshot::midi_at_time`]).
pub fn clip_pitch_analysis_can_be_produced(
    tl: &TimelineState,
    clip: &crate::state::Clip,
    frame_period_ms: f64,
) -> bool {
    if !clip_is_analysis_candidate(tl, clip, crate::fcpe_onnx::is_available()) {
        return false;
    }
    // No key (missing identity / non-positive length): the scheduler skips, so claim nothing.
    let Some(ck) = clip_pitch_key(clip, frame_period_ms) else {
        return false;
    };
    !is_unproducible(&ck.key)
}

pub fn get_clips_for_root<'a>(tl: &'a TimelineState, root_track_id: &str) -> Vec<&'a Clip> {
    let mut out: Vec<&'a Clip> = tl
        .clips
        .iter()
        .filter(|c| tl.resolve_root_track_id(&c.track_id).as_deref() == Some(root_track_id))
        .collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

#[cfg(test)]
mod tests;
