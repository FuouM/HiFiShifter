//! Resumable scan that folds fake-stereo takes: one implementation, two triggers.
//!
//! Design notes: docs/backend/src-tauri/commands/channel_scan.md

use hifishifter_kernel::sync::MutexExt;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use tauri::{Emitter, Manager};

use crate::state::AppState;
use hifishifter_kernel::channel_decision;
use hifishifter_kernel::channel_policy::{
    self, AppliedResolution, ChannelResolution, ChannelScanOutcome,
};
use hifishifter_kernel::config::ChannelImportPolicy;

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

/// Minimal snapshot of a candidate take (large fields such as waveform previews not cloned).
#[derive(Debug, Clone)]
pub struct ScanTarget {
    pub clip_id: String,
    pub take_id: String,
    pub name: String,
    pub source_path: Option<String>,
    pub source_channels: Option<u16>,
    pub region: Option<(f64, f64)>,
    /// Content fingerprint persisted on the take (compared against the decision record).
    pub fingerprint: Option<u64>,
    pub policy_sig: u64,
}

/// By-product of candidate filtering: **why** there are no candidates (selection mismatch,
/// no audio source, or all user-sealed all look like "0 takes" in the UI).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ScanEligibility {
    /// Total clips in the project (unaffected by selection); tells an empty project apart
    /// from a selection that does not match it.
    pub project_clips: usize,
    pub matched_clips: usize,
    pub takes_seen: usize,
    /// Takes skipped because they have **no audio source**.
    pub skipped_no_source: usize,
    /// Takes skipped due to a **trusted user seal** (automatic scans only).
    pub skipped_user_seal: usize,
    /// Sealed takes that an **explicit command** included anyway.
    pub overrode_user_seal: usize,
}

/// Result of [`collect_targets`]: candidates plus filter statistics.
pub struct TargetSelection {
    pub targets: Vec<ScanTarget>,
    pub eligibility: ScanEligibility,
}

/// Audio source path of a take, resolved with **render semantics**: the take's own path
/// first, then (active take only) the clip projection. See the design notes.
fn take_audio_source(clip: &crate::state::Clip, take: &crate::state::ClipTake) -> Option<String> {
    let own = take
        .source_path
        .as_deref()
        .map(str::trim)
        .filter(|path| !path.is_empty());
    if let Some(path) = own {
        return Some(path.to_string());
    }
    let is_active = clip.active_take_id.as_deref() == Some(take.id.as_str());
    if !is_active {
        return None;
    }
    clip.source_path()
        .as_deref()
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(str::to_string)
}

/// Locked phase: collect candidate takes.
///
/// `only_clip_ids = Some` restricts to those clips (manual selection), `None` = whole
/// project. `include_settled` also collects already-decided takes (manual re-scan);
/// otherwise only [`channel_decision::needs_auto_scan`] candidates.
///
/// `respect_user_seal`: `true` (automatic scan) skips takes with a trusted seal; `false`
/// (explicit command) does not let the seal veto, but records it in
/// [`ScanEligibility::overrode_user_seal`] for honest reporting.
pub fn collect_targets(
    timeline: &crate::state::TimelineState,
    only_clip_ids: Option<&std::collections::HashSet<String>>,
    policy: &ChannelImportPolicy,
    include_settled: bool,
    respect_user_seal: bool,
) -> TargetSelection {
    let policy_sig = policy.detect_options().signature();
    let mut targets = Vec::new();
    let mut eligibility = ScanEligibility {
        project_clips: timeline.clips.len(),
        ..ScanEligibility::default()
    };
    for clip in &timeline.clips {
        if let Some(filter) = only_clip_ids {
            if !filter.contains(&clip.id) {
                continue;
            }
        }
        eligibility.matched_clips += 1;

        // With empty `takes` the projection **is** the only take (same materialization rule
        // as `sync_take_from_flat`); skipping it would reintroduce "audible but unscannable".
        let synthesized;
        let takes: &[crate::state::ClipTake] = if clip.takes.is_empty() {
            synthesized = [crate::state::ClipTake::from_clip(clip)];
            &synthesized
        } else {
            &clip.takes
        };

        for take in takes {
            eligibility.takes_seen += 1;
            // Resolve the audio source with render semantics (see `take_audio_source`).
            let Some(source_path) = take_audio_source(clip, take) else {
                eligibility.skipped_no_source += 1;
                continue;
            };
            // User seal: automatic scans yield; explicit commands proceed but record it.
            let user_sealed = take
                .channel_decision
                .is_some_and(channel_decision::ChannelDecisionRecord::is_trusted_user_seal);
            if user_sealed {
                if respect_user_seal {
                    eligibility.skipped_user_seal += 1;
                    continue;
                }
                eligibility.overrode_user_seal += 1;
            }
            let region = channel_policy::take_consumption_region(take);
            let region_q = hifishifter_kernel::stereo_detect::quantize_region(region);
            if !include_settled
                && !channel_decision::needs_auto_scan(
                    take.channel_decision,
                    take.source_file_fingerprint,
                    policy_sig,
                    region_q,
                )
            {
                continue;
            }
            targets.push(ScanTarget {
                clip_id: clip.id.clone(),
                take_id: take.id.clone(),
                name: take.name.clone(),
                source_path: Some(source_path),
                source_channels: take.source_channels,
                region,
                fingerprint: take.source_file_fingerprint,
                policy_sig,
            });
        }
    }
    TargetSelection {
        targets,
        eligibility,
    }
}

pub struct PlannedTarget {
    pub target: ScanTarget,
    pub outcome: ChannelScanOutcome,
    pub resolution: ChannelResolution,
    /// Decision evidence; set only when `want_details` and the verdict is true stereo.
    pub detail: Option<hifishifter_kernel::stereo_detect::VerdictDetail>,
}

/// Unlocked phase: decide all candidates (**decodes audio**).
///
/// Grouped by source file (`scan_sources_grouped`), so decode cost scales with the file
/// count, not the reference count. With `want_details`, true-stereo takes get evidence
/// (out-of-tolerance ratio / max diff) from the decision cache, which the grouped scan just
/// filled, so no extra decode. Background scans pass `false`.
pub fn plan(
    targets: Vec<ScanTarget>,
    policy: &ChannelImportPolicy,
    want_details: bool,
) -> Vec<PlannedTarget> {
    let opts = policy.detect_options();
    let requests: Vec<channel_policy::ScanRequest<'_>> = targets
        .iter()
        .map(|target| channel_policy::ScanRequest {
            source_path: target.source_path.as_deref().map(Path::new),
            source_channels: target.source_channels,
            region: target.region,
        })
        .collect();
    let outcomes = channel_policy::scan_sources_grouped(&requests, policy);

    targets
        .into_iter()
        .enumerate()
        .map(|(index, target)| {
            let outcome = outcomes
                .get(index)
                .copied()
                .unwrap_or(ChannelScanOutcome::Pending);
            let ctx = channel_policy::DecisionContext {
                fingerprint: target.fingerprint,
                policy_sig: target.policy_sig,
                region_q: hifishifter_kernel::stereo_detect::quantize_region(target.region),
            };
            let detail = if want_details && outcome == ChannelScanOutcome::TrueStereo {
                target.source_path.as_deref().map(|path| {
                    hifishifter_kernel::stereo_detect::verdict_for_file_detailed(
                        Path::new(path),
                        target.region,
                        &opts,
                    )
                })
            } else {
                None
            };
            let resolution = outcome.resolution(policy, ctx);
            PlannedTarget {
                target,
                outcome,
                resolution,
                detail,
            }
        })
        .collect()
}

#[derive(Debug, Default, Clone)]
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
        crate::commands::playback::request_background_render(&app);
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
