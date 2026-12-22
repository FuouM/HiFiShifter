//! Render-reuse summary for one project load.
//!
//! Design notes: docs/backend/src-tauri/commands/render_summary.md

use hifishifter_kernel::sync::MutexExt;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

/// Settled outcome of one clip during a load.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipOutcome {
    /// Reused from the on-disk render cache (cross-session saving).
    DiskHit,
    /// Actually re-synthesized this time.
    Rendered,
    /// Synthesis failed.
    Failed,
}

#[derive(Debug, Default)]
struct LoadSummary {
    /// Total number of clips this project needs rendered.
    project_total: usize,
    /// `clip_id -> first outcome`. Deduplicated per clip: pass restarts and edit-driven
    /// re-renders during a load must not count the same clip twice.
    resolved: HashMap<String, ClipOutcome>,
    disk_hits: u64,
    rendered: u64,
    failed: u64,
    /// Total synthesis time counted into `rendered` (ms), used to estimate time saved.
    render_ms: f64,
    /// Accumulated disk-admission results (summed across passes).
    persisted: u64,
}

static SUMMARY: OnceLock<Mutex<LoadSummary>> = OnceLock::new();

fn summary() -> &'static Mutex<LoadSummary> {
    SUMMARY.get_or_init(|| Mutex::new(LoadSummary::default()))
}

/// Reset on open / new project (called by `cancel_background_render`, which runs
/// unconditionally on both paths).
pub fn reset() {
    *summary().lock_or_recover() = LoadSummary::default();
}

/// Records the total number of clips this project needs rendered. Every pass reports the same
/// value (it depends only on the clips needing pitch edit, not on analysis progress); the
/// maximum is kept so one faulty collection cannot shrink the denominator.
pub fn set_project_total(total: usize) {
    let mut s = summary().lock_or_recover();
    s.project_total = s.project_total.max(total);
}

/// Records one clip's outcome. A clip counts once; the only allowed rewrite is "failed, then
/// succeeded" (a retry worked), which is recorded as rendered.
pub fn note(clip_id: &str, outcome: ClipOutcome, render_elapsed: Duration) {
    let mut s = summary().lock_or_recover();
    match s.resolved.get(clip_id).copied() {
        Some(previous) => {
            if previous == ClipOutcome::Failed && outcome == ClipOutcome::Rendered {
                s.failed = s.failed.saturating_sub(1);
                s.rendered += 1;
                s.render_ms += render_elapsed.as_secs_f64() * 1000.0;
                s.resolved.insert(clip_id.to_string(), outcome);
            }
        }
        None => {
            match outcome {
                ClipOutcome::DiskHit => s.disk_hits += 1,
                ClipOutcome::Rendered => {
                    s.rendered += 1;
                    s.render_ms += render_elapsed.as_secs_f64() * 1000.0;
                }
                ClipOutcome::Failed => s.failed += 1,
            }
            s.resolved.insert(clip_id.to_string(), outcome);
        }
    }
}

/// Accumulates one pass's disk-admission results.
pub fn add_admission(persisted: u64) {
    let mut s = summary().lock_or_recover();
    s.persisted = s.persisted.saturating_add(persisted);
}

/// Project-level summary snapshot reported to the frontend.
#[derive(Debug, Clone, Copy, Default)]
pub struct RenderLoadSummary {
    /// Total clips this project needs rendered (denominator).
    pub project_total: u64,
    /// Clips reused from the disk cache (numerator).
    pub disk_hits: u64,
    /// Clips re-synthesized this time.
    pub rendered: u64,
    /// Clips whose synthesis failed.
    pub failed: u64,
    /// Entries admitted to disk (cumulative).
    pub persisted: u64,
    /// Estimated synthesis time saved (ms).
    pub saved_ms: u64,
}

/// Takes a snapshot.
pub fn snapshot() -> RenderLoadSummary {
    let s = summary().lock_or_recover();
    // Estimate time saved from the average real synthesis time of this load; with all hits
    // there are no samples, so 0.
    let avg_render_ms = if s.rendered > 0 {
        s.render_ms / s.rendered as f64
    } else {
        0.0
    };
    RenderLoadSummary {
        project_total: s.project_total as u64,
        disk_hits: s.disk_hits,
        rendered: s.rendered,
        failed: s.failed,
        persisted: s.persisted,
        saved_ms: (avg_render_ms * s.disk_hits as f64).round() as u64,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tests share the same global state and must run serially.
    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn with_fresh_summary<T>(f: impl FnOnce() -> T) -> T {
        let _guard = TEST_LOCK.lock_or_recover();
        reset();
        let out = f();
        reset();
        out
    }

    /// One clip counts once across several passes; this is where per-pass reporting goes wrong.
    #[test]
    fn repeated_resolutions_of_one_clip_count_once() {
        with_fresh_summary(|| {
            set_project_total(465);
            note("clip-a", ClipOutcome::DiskHit, Duration::ZERO);
            note("clip-a", ClipOutcome::DiskHit, Duration::ZERO);
            note("clip-a", ClipOutcome::Rendered, Duration::from_millis(50));

            let snap = snapshot();
            assert_eq!(snap.disk_hits, 1);
            assert_eq!(snap.rendered, 0, "首次结论是命中，后续重算不得改判");
            assert_eq!(snap.project_total, 465);
        });
    }

    /// Failed-then-succeeded must be re-judged honestly (the retry worked).
    #[test]
    fn a_later_success_upgrades_a_previous_failure() {
        with_fresh_summary(|| {
            note("clip-a", ClipOutcome::Failed, Duration::ZERO);
            assert_eq!(snapshot().failed, 1);

            note("clip-a", ClipOutcome::Rendered, Duration::from_millis(200));
            let snap = snapshot();
            assert_eq!(snap.failed, 0);
            assert_eq!(snap.rendered, 1);
        });
    }

    /// The denominator keeps the maximum: a pass that reports too small must not shrink it.
    #[test]
    fn project_total_never_shrinks() {
        with_fresh_summary(|| {
            set_project_total(465);
            set_project_total(6);
            assert_eq!(snapshot().project_total, 465);
        });
    }

    /// Time saved = average real synthesis time x reused count; 0 without synthesis samples.
    #[test]
    fn saved_ms_uses_the_average_real_render_cost() {
        with_fresh_summary(|| {
            // No synthesis samples: nothing to estimate from.
            note("clip-a", ClipOutcome::DiskHit, Duration::ZERO);
            assert_eq!(snapshot().saved_ms, 0);

            // Two syntheses of 100 ms each average 100 ms; one reuse saves 100 ms.
            note("clip-b", ClipOutcome::Rendered, Duration::from_millis(100));
            note("clip-c", ClipOutcome::Rendered, Duration::from_millis(100));
            assert_eq!(snapshot().saved_ms, 100);
        });
    }

    /// Reset must clear every accumulated value (nothing may leak across project switches).
    #[test]
    fn reset_clears_everything() {
        with_fresh_summary(|| {
            set_project_total(465);
            note("clip-a", ClipOutcome::DiskHit, Duration::ZERO);
            note("clip-b", ClipOutcome::Rendered, Duration::from_millis(10));
            add_admission(2);

            reset();
            let snap = snapshot();
            assert_eq!(snap.project_total, 0);
            assert_eq!(snap.disk_hits, 0);
            assert_eq!(snap.rendered, 0);
            assert_eq!(snap.persisted, 0);
        });
    }

    /// Disk-admission counts are summed across passes.
    #[test]
    fn admission_counts_accumulate_across_passes() {
        with_fresh_summary(|| {
            add_admission(2);
            add_admission(5);
            let snap = snapshot();
            assert_eq!(snap.persisted, 7);
        });
    }
}
