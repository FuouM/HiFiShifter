//! Process-wide shared ORT session slot: fast path, single-flight build, double check and the
//! generation-checked rebuild loop that the model modules used to copy.
//!
//! Design notes: docs/backend/hifishifter-kernel/ort/shared_session.md

use crate::sync::MutexExt;
use crate::vocoder_ort_session::{
    acquire_session_build_lock, ep_settings_generation, SessionBuildError,
};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

/// Bounded wait for the global build lease: on timeout the load fails (that clip fails, the pass
/// continues) instead of blocking the render thread behind a hung build.
const BUILD_LOCK_WAIT: Duration = Duration::from_secs(20);

/// An EP change during a build discards the stale result; give up after this many rebuilds.
const BUILD_ATTEMPTS: usize = 3;

/// How a model treats a poisoned container lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PoisonPolicy {
    /// Fail the load with an error (FCPE, NSF-HiFiGAN).
    Error,
    /// Take the guard over (HNSEP).
    Recover,
}

type Slot<T> = Mutex<Option<Arc<T>>>;

/// The shared session of one model. The Mutex only swaps the `Arc` (so an EP switch can replace
/// the session) and is never held across a build: builds take seconds and may hang on driver
/// problems, which would freeze device switching and shutdown cleanup.
pub(crate) struct SharedSession<T> {
    slot: OnceLock<Slot<T>>,
    /// Log prefix, e.g. `"fcpe"`.
    label: &'static str,
    poison: PoisonPolicy,
}

impl<T> SharedSession<T> {
    pub(crate) const fn new(label: &'static str, poison: PoisonPolicy) -> Self {
        Self {
            slot: OnceLock::new(),
            label,
            poison,
        }
    }

    fn lock<'a>(&self, slot: &'a Slot<T>) -> Result<MutexGuard<'a, Option<Arc<T>>>, String> {
        match self.poison {
            PoisonPolicy::Error => slot
                .lock()
                .map_err(|e| format!("SHARED_SESSION lock poisoned: {e}")),
            PoisonPolicy::Recover => Ok(slot.lock_or_recover()),
        }
    }

    /// Returns the shared session, building it with `build` when absent. `build` does all
    /// per-model work (ORT init, path resolution, digest checks, the session itself) and runs
    /// under the global build lease, never under the container lock.
    pub(crate) fn get_or_build(
        &self,
        build: impl FnMut() -> Result<T, String>,
    ) -> Result<Arc<T>, SessionBuildError> {
        self.get_or_build_with(
            || acquire_session_build_lock(BUILD_LOCK_WAIT),
            ep_settings_generation,
            build,
        )
    }

    /// [`Self::get_or_build`] with the lease and the EP generation injected (for tests).
    fn get_or_build_with<Lease>(
        &self,
        acquire_lease: impl FnOnce() -> Result<Lease, SessionBuildError>,
        generation: impl Fn() -> u64,
        mut build: impl FnMut() -> Result<T, String>,
    ) -> Result<Arc<T>, SessionBuildError> {
        let slot = self.slot.get_or_init(|| Mutex::new(None));
        // Fast path: an existing session is cloned and returned.
        if let Some(session) = self.lock(slot)?.clone() {
            return Ok(session);
        }
        // Slow path: one session build (create + smoke test) at a time process-wide. DirectML
        // device creation and first inference must not run concurrently with other DML work or
        // the driver hangs. A second arrival for the same model waits here and reuses the result
        // through the double check below. A hang is bounded by the smoke-test timeout; the wait
        // itself is bounded too (`BUILD_LOCK_WAIT`).
        let _build_flight = acquire_lease()?;
        // Double check: another thread (async prewarm after a device switch) may have finished
        // building while this one waited.
        if let Some(session) = self.lock(slot)?.clone() {
            return Ok(session);
        }
        // The EP setting changed during the build (the user switching devices repeatedly): the
        // result is stale, discard it and rebuild.
        for _ in 0..BUILD_ATTEMPTS {
            let generation_before = generation();
            let session = build()?;
            if generation() != generation_before {
                log::warn!(
                    "[{}] inference device changed during session build — rebuilding with the new EP",
                    self.label
                );
                continue;
            }
            let mut guard = self.lock(slot)?;
            // Another thread (async prewarm / a concurrent render thread) may have installed a
            // session meanwhile: reuse it to avoid a needless swap and a repeated smoke test.
            if let Some(existing) = guard.as_ref() {
                return Ok(existing.clone());
            }
            let arc = Arc::new(session);
            *guard = Some(arc.clone());
            return Ok(arc);
        }
        Err("inference device kept changing during session build".into())
    }

    /// Empties the slot so the next load rebuilds with the current EP choice. A poisoned lock is
    /// left alone.
    pub(crate) fn reset(&self) {
        if let Some(slot) = self.slot.get() {
            if let Ok(mut guard) = slot.lock() {
                *guard = None;
            }
        }
    }

    /// Drops the session to release GPU/CPU memory at app exit, logging at `dropped_level`. Uses
    /// try_lock with a short spin (about 500 ms) so a thread stuck holding the lock (a hung GPU
    /// operation) cannot block shutdown forever.
    pub(crate) fn drop_at_shutdown(&self, dropped_level: log::Level) {
        if let Some(slot) = self.slot.get() {
            for _ in 0..10 {
                if let Ok(mut guard) = slot.try_lock() {
                    *guard = None;
                    log::log!(dropped_level, "[{}] shared session dropped", self.label);
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            log::error!(
                "[{}] WARNING: could not acquire SHARED_SESSION lock at shutdown — giving up",
                self.label
            );
        }
    }

    /// Whether the container was ever created (a load reached it).
    #[cfg(test)]
    pub(crate) fn is_initialized(&self) -> bool {
        self.slot.get().is_some()
    }
}

#[cfg(test)]
mod tests;
