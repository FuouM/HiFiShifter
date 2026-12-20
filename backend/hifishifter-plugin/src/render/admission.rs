//! Process-wide admission for full re-renders: bounds concurrent whole-range syntheses.
//!
//! Design notes: docs/backend/hifishifter-plugin/render/admission.md

use std::sync::atomic::{AtomicUsize, Ordering};

/// Upper bound on concurrent re-renders (default `cores / 2` clamped to 1..=4;
/// `HFS_RENDER_CONCURRENCY` overrides, 1..=16).
fn limit() -> usize {
    static LIMIT: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *LIMIT.get_or_init(|| {
        if let Some(value) = std::env::var("HFS_RENDER_CONCURRENCY")
            .ok()
            .and_then(|raw| raw.trim().parse::<usize>().ok())
        {
            return value.clamp(1, 16);
        }
        let cores = std::thread::available_parallelism().map_or(2, |value| value.get());
        (cores / 2).clamp(1, 4)
    })
}

/// Process-wide admission counter.
#[derive(Default)]
pub(crate) struct RenderAdmission {
    active: AtomicUsize,
}

impl RenderAdmission {
    /// Takes a slot; backs off for a bounded time when none is free, then lets the render through.
    ///
    /// The guard returns the slot on drop. `admitted == false` marks a timeout pass-through
    /// (visible in diagnostics so the bound can be audited).
    pub(crate) fn acquire(&self) -> AdmissionPermit<'_> {
        let ceiling = limit();
        // Bounded spin: wait at most 2 s, then render anyway.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            let current = self.active.load(Ordering::Acquire);
            if current < ceiling
                && self
                    .active
                    .compare_exchange(current, current + 1, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            {
                return AdmissionPermit {
                    admission: self,
                    admitted: true,
                };
            }
            if std::time::Instant::now() >= deadline {
                return AdmissionPermit {
                    admission: self,
                    admitted: false,
                };
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    /// Re-renders currently running (diagnostics).
    pub(crate) fn active(&self) -> usize {
        self.active.load(Ordering::Acquire)
    }

    /// This process's bound (diagnostics).
    pub(crate) fn ceiling(&self) -> usize {
        limit()
    }
}

/// A slot that has been taken.
pub(crate) struct AdmissionPermit<'a> {
    admission: &'a RenderAdmission,
    /// `false` = timeout pass-through (no slot held, so none is returned).
    admitted: bool,
}

impl AdmissionPermit<'_> {
    /// Whether this permit really holds a slot.
    pub(crate) fn admitted(&self) -> bool {
        self.admitted
    }
}

impl Drop for AdmissionPermit<'_> {
    fn drop(&mut self) {
        if self.admitted {
            self.admission.active.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

/// The single process-wide admission.
pub(crate) fn global_admission() -> &'static RenderAdmission {
    static ADMISSION: std::sync::OnceLock<RenderAdmission> = std::sync::OnceLock::new();
    ADMISSION.get_or_init(RenderAdmission::default)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Invariant: with all slots taken, `acquire` still returns (timeout pass-through);
    /// it never blocks forever.
    #[test]
    fn an_exhausted_admission_still_lets_the_render_through() {
        let admission = RenderAdmission::default();
        let ceiling = admission.ceiling();
        let mut held = Vec::new();
        for _ in 0..ceiling {
            let permit = admission.acquire();
            assert!(permit.admitted(), "上界之内必须拿到名额");
            held.push(permit);
        }
        assert_eq!(admission.active(), ceiling);
        let started = std::time::Instant::now();
        let overflow = admission.acquire();
        assert!(
            !overflow.admitted(),
            "名额用尽时必须走「超时放行」而不是假装占到"
        );
        assert!(
            started.elapsed() >= std::time::Duration::from_millis(500),
            "放行之前必须真的退让过一段时间"
        );
        assert_eq!(admission.active(), ceiling, "超时放行不得记账");
        drop(held);
        assert_eq!(admission.active(), 0, "守卫离开必须归还名额");
        let again = admission.acquire();
        assert!(again.admitted(), "归还之后必须能重新拿到名额");
    }
}
