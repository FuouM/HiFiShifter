//! Region-to-host-item binding: verify first, solve second, bounded backoff on failure
//! (WP-9 / RC-9).
//!
//! Design notes: docs/backend/hifishifter-plugin/render/extension/binding_retry.md

use std::time::{Duration, Instant};

/// Whether a region's playback range still lies inside a host item's playback range. Uses the
/// same epsilon as the containment criterion of `unique_geometry_for_region`: binding and
/// verification must give the same answer.
pub(super) fn region_still_inside_item(
    region_start: f64,
    region_duration: f64,
    item_start: f64,
    item_duration: f64,
) -> bool {
    const EPS: f64 = hifishifter_kernel::editor::assembly::CONTAINMENT_EPS_SEC;
    // A zero-length / non-finite region has nothing to verify (the mapping layer rejected it).
    if !(region_duration.is_finite() && region_duration > 0.0) {
        return false;
    }
    let region_end = region_start + region_duration;
    let item_end = item_start + item_duration.max(0.0);
    region_start.is_finite()
        && region_end.is_finite()
        && item_start.is_finite()
        && item_end.is_finite()
        && region_start >= item_start - EPS
        && region_end <= item_end + EPS
}

/// State machine of binding verification/solving (one per instance; `reset` when the assignment
/// changes). Per instance, not per document, so one instance's failure does not stall the others.
#[derive(Debug, Default)]
pub(super) struct BindingRetry {
    /// Consecutive failures (verification and solve failures both mean "not bound this round").
    failures: u32,
    /// Earliest time of the next re-solve (`None` = any time).
    retry_at: Option<Instant>,
    /// Reading: rounds that passed verification.
    pub(super) verified: u64,
    /// Reading: rounds that really re-solved.
    pub(super) resolved: u64,
    /// Reading: times "awaiting the host" was entered (+1 at the transition only).
    pub(super) awaiting: u64,
    /// The region keys of the last failure: backoff is about "this set keeps failing to bind", so
    /// a reassignment to another set must not inherit the old failure count.
    keys: Vec<u64>,
}

impl BindingRetry {
    /// The first failure gets no backoff: the inventory lagging one round is normal.
    const FIRST_FAILURE_IS_FREE: u32 = 1;

    /// Backoff tiers: 2 s / 4 s / 8 s (8 s afterwards).
    const BACKOFF: [Duration; 3] = [
        Duration::from_secs(2),
        Duration::from_secs(4),
        Duration::from_secs(8),
    ];

    /// After this many consecutive failures re-solving stops until a fact changes (`reset`): it
    /// is a structural verdict, and otherwise it would be a never-converging whole-project
    /// enumeration every 8 s on the host thread.
    const MAX_ATTEMPTS: u32 = 5;

    /// Round start: restart from scratch when the assignment changed.
    pub(super) fn begin_round(&mut self, keys: &[u64]) {
        if self.keys != keys {
            self.keys = keys.to_vec();
            self.reset();
        }
    }

    /// Verification passed: the binding still holds; reset the backoff.
    pub(super) fn note_verified(&mut self) {
        self.verified = self.verified.saturating_add(1);
        self.failures = 0;
        self.retry_at = None;
    }

    /// Re-solve succeeded: the binding was rebuilt; reset the backoff.
    pub(super) fn note_resolved(&mut self) {
        self.resolved = self.resolved.saturating_add(1);
        self.failures = 0;
        self.retry_at = None;
    }

    /// Nothing bound this round (verification and solve both failed).
    pub(super) fn note_failed(&mut self, now: Instant) {
        self.failures = self.failures.saturating_add(1);
        if self.failures <= Self::FIRST_FAILURE_IS_FREE {
            return;
        }
        let step = (self.failures - Self::FIRST_FAILURE_IS_FREE - 1) as usize;
        let backoff = Self::BACKOFF[step.min(Self::BACKOFF.len() - 1)];
        self.retry_at = Some(now + backoff);
        if self.failures == Self::FIRST_FAILURE_IS_FREE + 1 {
            // Count once at the transition into "awaiting the host" (a state change, not a
            // per-round reading).
            self.awaiting = self.awaiting.saturating_add(1);
        }
    }

    /// Whether this round may really solve.
    pub(super) fn may_solve(&self, now: Instant) -> bool {
        self.failures < Self::MAX_ATTEMPTS && self.retry_at.is_none_or(|at| now >= at)
    }

    /// Whether it is in "awaiting the host" (backing off or given up).
    pub(super) fn is_awaiting(&self, now: Instant) -> bool {
        self.failures > Self::FIRST_FAILURE_IS_FREE && !self.may_solve(now)
    }

    /// A fact changed (assignment / document / inventory generation): start over.
    pub(super) fn reset(&mut self) {
        self.failures = 0;
        self.retry_at = None;
    }

    /// Consecutive failure count (readings / tests).
    pub(super) fn failures(&self) -> u32 {
        self.failures
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> Instant {
        Instant::now()
    }

    /// Invariant: the containment criterion shares the binding criterion's epsilon.
    #[test]
    fn a_region_inside_an_item_still_verifies() {
        assert!(region_still_inside_item(1.0, 2.0, 0.5, 4.0));
        // Exactly touching counts (same epsilon as the binding criterion).
        assert!(region_still_inside_item(0.0, 2.0, 0.0, 2.0));
        // The item shrank so it no longer fits: verification fails.
        assert!(!region_still_inside_item(0.0, 4.0, 0.0, 2.0));
        // The item moved away: verification fails.
        assert!(!region_still_inside_item(0.0, 2.0, 3.0, 2.0));
    }

    /// A zero-length / non-finite region never verifies (it cannot bind anyway).
    #[test]
    fn a_degenerate_region_never_verifies() {
        assert!(!region_still_inside_item(0.0, 0.0, 0.0, 2.0));
        assert!(!region_still_inside_item(f64::NAN, 2.0, 0.0, 2.0));
        assert!(!region_still_inside_item(0.0, 2.0, 0.0, f64::NAN));
    }

    /// Invariant: the first failure has no backoff; from the second, 2 s / 4 s / 8 s.
    #[test]
    fn the_second_failure_starts_the_backoff() {
        let mut retry = BindingRetry::default();
        let start = now();
        retry.note_failed(start);
        assert_eq!(retry.failures(), 1);
        assert!(retry.may_solve(start), "第一次失败立刻可以重试");
        assert!(!retry.is_awaiting(start));

        retry.note_failed(start);
        assert_eq!(retry.awaiting, 1, "转入等待记一次");
        assert!(!retry.may_solve(start), "第二次失败进入 2 s 退避");
        assert!(retry.is_awaiting(start));
        assert!(retry.may_solve(start + Duration::from_secs(2)));

        retry.note_failed(start);
        assert!(!retry.may_solve(start + Duration::from_secs(3)));
        assert!(retry.may_solve(start + Duration::from_secs(4)));

        retry.note_failed(start);
        assert!(!retry.may_solve(start + Duration::from_secs(7)));
        assert!(retry.may_solve(start + Duration::from_secs(8)));
        assert_eq!(retry.awaiting, 1, "等待只记一次，不按轮次累加");
    }

    /// Invariant: consecutive failures stop at the cap until a fact changes.
    #[test]
    fn the_attempts_are_capped_until_something_changes() {
        let mut retry = BindingRetry::default();
        let start = now();
        for _ in 0..BindingRetry::MAX_ATTEMPTS {
            retry.note_failed(start);
        }
        assert_eq!(retry.failures(), BindingRetry::MAX_ATTEMPTS);
        assert!(!retry.may_solve(start + Duration::from_secs(600)));
        retry.reset();
        assert!(retry.may_solve(start), "分配变了 ⇒ 重新开始");
        assert_eq!(retry.failures(), 0);
    }

    /// A success clears the backoff completely (not "minus one").
    #[test]
    fn a_success_clears_the_backoff() {
        let mut retry = BindingRetry::default();
        let start = now();
        retry.note_failed(start);
        retry.note_failed(start);
        assert!(!retry.may_solve(start));
        retry.note_resolved();
        assert!(retry.may_solve(start));
        assert_eq!(retry.resolved, 1);
        retry.note_verified();
        assert_eq!(retry.verified, 1);
        assert!(retry.may_solve(start));
    }
}
