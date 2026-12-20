//! Background prewarm bookkeeping of one ONNX model: the non-blocking basis of `is_available()`.
//!
//! Design notes: docs/backend/hifishifter-kernel/ort.md

use crate::sync::MutexExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

/// Prewarm state of one model. `result`: `None` = not tried / in progress; `Some(Ok)` = ready;
/// `Some(Err)` = failed.
pub(crate) struct PrewarmState {
    result: Mutex<Option<Result<(), String>>>,
    started: AtomicBool,
    logged_unavailable: AtomicBool,
}

impl PrewarmState {
    pub(crate) const fn new() -> Self {
        Self {
            result: Mutex::new(None),
            started: AtomicBool::new(false),
            logged_unavailable: AtomicBool::new(false),
        }
    }

    /// Claims the single prewarm run; false when one already started.
    pub(crate) fn try_start(&self) -> bool {
        !self.started.swap(true, Ordering::AcqRel)
    }

    /// Books the prewarm verdict (see `vocoder_ort_session::prewarm_verdict`). `None` is not a
    /// verdict (lease busy): the claim is released so a later call may prewarm again.
    pub(crate) fn finish(&self, verdict: Option<Result<(), String>>) {
        match verdict {
            Some(verdict) => {
                *self.result.lock_or_recover() = Some(verdict);
            }
            None => self.started.store(false, Ordering::Release),
        }
    }

    /// Error message once the model is definitively unavailable ("not tried yet" does not count).
    pub(crate) fn confirmed_unavailable(&self) -> Option<String> {
        let guard = self.result.lock_or_recover();
        match guard.as_ref() {
            Some(Err(e)) => Some(e.clone()),
            _ => None,
        }
    }

    /// True exactly once: the first caller may log the unavailability, later ones stay quiet.
    pub(crate) fn first_unavailable_report(&self) -> bool {
        !self.logged_unavailable.swap(true, Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(crate) fn started(&self) -> bool {
        self.started.load(Ordering::Acquire)
    }
}
