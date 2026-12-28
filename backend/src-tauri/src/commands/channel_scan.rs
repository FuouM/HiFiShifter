//! Resumable scan that folds fake-stereo takes: one implementation, two triggers.
//!
//! Design notes: docs/backend/src-tauri/commands/channel_scan.md

use hifishifter_kernel::sync::MutexExt;
use std::sync::atomic::{AtomicU64, Ordering};

use tauri::{Emitter, Manager};

use crate::state::AppState;
use hifishifter_kernel::channel_policy::{self, AppliedResolution};

/// Scan generation: bumped on project switch so in-flight background scans drop their
/// results (otherwise they would write into same-id takes of the new project).
static CHANNEL_SCAN_GENERATION: AtomicU64 = AtomicU64::new(0);

static CHANNEL_SCAN_ACTIVE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// A new request arrived mid-scan: run another round when this one ends. Concurrent
/// requests must not be dropped (the running scan may already have its snapshot).
static CHANNEL_SCAN_REQUESTED_AGAIN: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Bump the generation to invalidate in-flight scans. Called on project open / new.
pub(crate) fn bump_generation() {
    CHANNEL_SCAN_GENERATION.fetch_add(1, Ordering::AcqRel);
}

fn current_generation() -> u64 {
    CHANNEL_SCAN_GENERATION.load(Ordering::Acquire)
}

pub use hifishifter_kernel::channel_scan::{collect_targets, plan, PlannedTarget};

/// Write-back counters.
#[derive(Default)]
pub struct ApplyStats {
    pub folded: usize,
    pub recorded: usize,
    pub pending: usize,
    /// `(clip_id, take_id, mode)` entries whose mode was really written, used to fill
    /// `applied_mode` in the scan report ("should fold" does not mean "changed this time").
    pub applied: Vec<(String, String, i32)>,
}

/// Locked phase: write results back into the timeline (no I/O).
///
/// A non-`None` `expected_generation` is checked first; a mismatch abandons everything and
/// returns `None`. `with_undo` leaves an undo step (manual commands yes, background
/// migration no); the step is taken lazily, before the first real mode write.
pub fn apply_planned(
    state: &AppState,
    planned: &[PlannedTarget],
    expected_generation: Option<u64>,
    with_undo: bool,
) -> Option<ApplyStats> {
    if let Some(expected) = expected_generation {
        if expected != current_generation() {
            return None;
        }
    }

    let mut stats = ApplyStats::default();
    // (clip_id, is active take): used for cache invalidation and formant rescheduling.
    let mut mode_changed_clips: Vec<(String, bool)> = Vec::new();
    let mut any_record_change = false;

    {
        let mut timeline = state.timeline.lock_or_recover();

        // Lazy undo point: only if this batch has an audible change. Decision records are
        // internal bookkeeping and must not leave an undo step, nor must no-op folds. The
        // borrow ends here so the mutable pass below can take `timeline`.
        if with_undo {
            let needs_checkpoint = {
                let snapshot: &crate::state::TimelineState = &timeline;
                planned.iter().any(|item| {
                    let Some(clip) = snapshot
                        .clips
                        .iter()
                        .find(|clip| clip.id == item.target.clip_id)
                    else {
                        return false;
                    };
                    // Same resolution as the write path (empty `takes`: projection is the
                    // only take); a mismatch would miss the undo step for a pending change.
                    let synthesized;
                    let take = match clip
                        .takes
                        .iter()
                        .find(|take| take.id == item.target.take_id)
                    {
                        Some(take) => Some(take),
                        None if clip.takes.is_empty() => {
                            synthesized = crate::state::ClipTake::from_clip(clip);
                            Some(&synthesized)
                        }
                        None => None,
                    };
                    take.map(|take| channel_policy::resolution_changes_mode(take, item.resolution))
                        .unwrap_or(false)
                })
            };
            if needs_checkpoint {
                state.checkpoint_timeline(&timeline, crate::state::HistoryOp::TakeChannelMode);
            }
        }

        for item in planned {
            if item.outcome.is_pending() {
                stats.pending += 1;
            }
            let Some(clip) = timeline
                .clips
                .iter_mut()
                .find(|clip| clip.id == item.target.clip_id)
            else {
                continue;
            };
            // The candidate may be a projection-as-only-take (empty `takes`, see
            // `collect_targets`): materialize first, or the id lookup below misses and the
            // fold is silently dropped.
            if clip.takes.is_empty() {
                clip.sync_take_from_flat();
            }
            let is_active = clip.active_take_id.as_deref() == Some(item.target.take_id.as_str());
            let Some(take) = clip
                .takes
                .iter_mut()
                .find(|take| take.id == item.target.take_id)
            else {
                continue;
            };

            let applied: AppliedResolution =
                channel_policy::apply_resolution(take, item.resolution);
            if !applied.any() {
                continue;
            }
            if applied.mode_changed {
                stats.folded += 1;
                if let Some(mode) = item.resolution.mode {
                    stats
                        .applied
                        .push((clip.id.clone(), item.target.take_id.clone(), mode));
                }
                mode_changed_clips.push((clip.id.clone(), is_active));
            }
            if applied.record_changed {
                any_record_change = true;
                stats.recorded += 1;
            }

            // Channel mode is an in-memory projection of the active take: materialize back
            // after editing, or the next sync overwrites it with the stale projection.
            if is_active {
                let materialized = clip
                    .takes
                    .iter()
                    .find(|take| take.id == item.target.take_id)
                    .cloned();
                if let Some(take) = materialized {
                    take.apply_to_clip(clip);
                }
            }
        }

        if !mode_changed_clips.is_empty() {
            for (clip_id, is_active) in &mode_changed_clips {
                crate::commands::timeline::invalidate_take_related_caches(clip_id);
                if *is_active {
                    crate::commands::timeline::maybe_schedule_formant_rebuild(
                        state, &timeline, clip_id,
                    );
                }
            }
            state.audio_engine.update_timeline(timeline.clone());
        } else if any_record_change {
            // Bookkeeping-only: the engine still needs the new timeline (records ride in the
            // snapshot), but no render cache is invalidated since the sound is unchanged.
            state.audio_engine.update_timeline(timeline.clone());
        }
    }

    Some(stats)
}

fn emit_progress(app: &tauri::AppHandle, done: usize, total: usize, stats: &ApplyStats) {
    let _ = app.emit(
        "channel_scan_progress",
        serde_json::json!({
            "done": done,
            "total": total,
            "folded": stats.folded,
            "pending": stats.pending,
            "finished": done >= total,
        }),
    );
}

/// Request a background channel-scan round (called after opening a project).
///
/// Background pre-render is requested only **after** the scan: folding invalidates render
/// caches. Without candidates, rendering is released immediately.
pub(crate) fn request_channel_scan(app: &tauri::AppHandle) {
    if CHANNEL_SCAN_ACTIVE.swap(true, Ordering::AcqRel) {
        // A round is running and may have its snapshot already (import / relink happened
        // after collection): mark "run again" for the running round to pick up.
        CHANNEL_SCAN_REQUESTED_AGAIN.store(true, Ordering::Release);
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        loop {
            CHANNEL_SCAN_REQUESTED_AGAIN.store(false, Ordering::Release);
            let generation = current_generation();
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run_scan_pass(&app, generation);
            }));
            if result.is_err() {
                log::error!("[channel_scan] background scan panicked");
                // No retry spin on error (a persistent fault would become a busy loop).
                CHANNEL_SCAN_REQUESTED_AGAIN.store(false, Ordering::Release);
            }
            if !CHANNEL_SCAN_REQUESTED_AGAIN.swap(false, Ordering::AcqRel) {
                break;
            }
        }
        CHANNEL_SCAN_ACTIVE.store(false, Ordering::Release);
        // Always release pre-render, or one failure would stall rendering forever.
        crate::render_scheduler::request_render(&app);
    });
}

/// One scan round: collect, decide, write back. The generation is checked before write-back.
fn run_scan_pass(app: &tauri::AppHandle, generation: u64) {
    let state = match app.try_state::<AppState>() {
        Some(state) => state,
        None => return,
    };
    let policy = hifishifter_kernel::config::channel_import_policy();

    let targets = {
        let timeline = state.timeline.lock_or_recover();
        collect_targets(&timeline, None, &policy, false, true)
    };
    let total = targets.targets.len();
    if total == 0 {
        return;
    }
    let targets = targets.targets;
    log::info!("[channel_scan] scanning {total} take(s) needing a channel decision");
    emit_progress(app, 0, total, &ApplyStats::default());

    // Decide in batches, writing back and reporting progress after each; this gives big
    // projects feedback and detects a mid-scan project switch earlier.
    const BATCH: usize = 64;
    let mut done = 0usize;
    let mut total_stats = ApplyStats::default();
    for chunk in targets.chunks(BATCH) {
        let planned = plan(chunk.to_vec(), &policy, false);
        match apply_planned(&state, &planned, Some(generation), false) {
            Some(stats) => {
                total_stats.folded += stats.folded;
                total_stats.recorded += stats.recorded;
                total_stats.pending += stats.pending;
            }
            // Generation mismatch: project switched, drop the remaining work.
            None => {
                log::info!("[channel_scan] superseded by a project switch; aborting pass");
                return;
            }
        }
        done += chunk.len();
        emit_progress(app, done, total, &total_stats);
    }

    if total_stats.folded > 0 {
        log::info!(
            "[channel_scan] folded {} take(s) to mono ({} still unreadable)",
            total_stats.folded,
            total_stats.pending
        );
    }
}

#[cfg(test)]
mod tests;
