//! FCPE session pool. The capacity is 1 (the App / VST behavior: one shared session) unless a
//! scope raises it, so headless batch workers can run FCPE inference in parallel.
//!
//! Design notes: docs/backend/hifishifter-kernel/fcpe_onnx.md

use crate::sync::MutexExt;
use crate::vocoder_ort_session::{ep_settings_generation, SessionBuildError};
use ort::session::Session;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

/// More sessions cost more GPU memory than they buy in throughput.
const MAX_SESSIONS: usize = 4;

/// Idle sessions, each with the EP generation it was built for, and the number of sessions that
/// exist (idle + leased + building).
struct PoolState<S> {
    idle: Vec<(S, u64)>,
    total: usize,
}

pub(super) struct SessionPool<S> {
    state: Mutex<PoolState<S>>,
    changed: Condvar,
    limit: AtomicUsize,
}

impl<S> SessionPool<S> {
    pub(super) const fn new() -> Self {
        Self {
            state: Mutex::new(PoolState {
                idle: Vec::new(),
                total: 0,
            }),
            changed: Condvar::new(),
            limit: AtomicUsize::new(1),
        }
    }

    fn limit(&self) -> usize {
        self.limit.load(Ordering::Acquire).max(1)
    }

    fn set_limit(&self, limit: usize) -> usize {
        let previous = self.limit.swap(limit, Ordering::AcqRel);
        self.changed.notify_all();
        previous
    }

    /// Books the end of one session (stale, failed or surplus).
    fn retire(&self) {
        let mut state = self.state.lock_or_recover();
        state.total = state.total.saturating_sub(1);
        drop(state);
        self.changed.notify_all();
    }

    /// Takes an idle session of the current EP generation, or builds one when the pool has
    /// capacity. If every slot is busy the caller waits for a return.
    pub(super) fn acquire(
        &self,
        current_generation: impl Fn() -> u64,
        mut build: impl FnMut() -> Result<(S, u64), SessionBuildError>,
    ) -> Result<(S, u64), SessionBuildError> {
        loop {
            // Re-read on every iteration: a waiter may wake after a device switch and must not
            // start a build for the generation it originally saw.
            let generation = current_generation();
            let mut state = self.state.lock_or_recover();
            while let Some((session, built_for)) = state.idle.pop() {
                if built_for == generation {
                    return Ok((session, built_for));
                }
                state.total = state.total.saturating_sub(1);
            }
            if state.total >= self.limit() {
                drop(
                    self.changed
                        .wait(state)
                        .unwrap_or_else(PoisonError::into_inner),
                );
                continue;
            }
            state.total += 1;
            // Never held across a build (seconds), nor into the next iteration, which locks again.
            drop(state);
            match build() {
                Ok((session, built_for)) if current_generation() == built_for => {
                    return Ok((session, built_for));
                }
                // The EP changed during the build: drop the stale session and retry.
                Ok(_) => self.retire(),
                Err(error) => {
                    self.retire();
                    return Err(error);
                }
            }
        }
    }

    /// Returns a session to the idle pool, or retires it when its EP generation is stale or the
    /// pool no longer has room for it.
    pub(super) fn give_back(&self, session: S, built_for: u64, current_generation: u64) {
        let mut state = self.state.lock_or_recover();
        if built_for == current_generation && state.total <= self.limit() {
            state.idle.push((session, built_for));
        } else {
            state.total = state.total.saturating_sub(1);
        }
        drop(state);
        self.changed.notify_all();
    }

    /// Drops every idle session; leased ones are retired when they come back stale.
    pub(super) fn clear(&self) {
        let mut state = self.state.lock_or_recover();
        let removed = std::mem::take(&mut state.idle);
        state.total = state.total.saturating_sub(removed.len());
        drop(state);
        self.changed.notify_all();
    }

    /// `(existing, idle)` session counts.
    #[cfg(test)]
    pub(super) fn counts(&self) -> (usize, usize) {
        let state = self.state.lock_or_recover();
        (state.total, state.idle.len())
    }
}

pub(super) static POOL: SessionPool<Arc<Mutex<Session>>> = SessionPool::new();

/// Scoped override of the pool capacity; dropping it restores the previous limit.
pub struct FcpeSessionPoolScope {
    previous: usize,
}

impl Drop for FcpeSessionPoolScope {
    fn drop(&mut self) {
        POOL.set_limit(self.previous);
    }
}

/// Temporarily raises the FCPE session pool capacity to `limit` (clamped to 1..=4).
pub fn scope_session_pool(limit: usize) -> FcpeSessionPoolScope {
    FcpeSessionPoolScope {
        previous: POOL.set_limit(limit.clamp(1, MAX_SESSIONS)),
    }
}

/// A checked-out session. Dropping it returns the session to the pool.
pub(super) struct SessionLease {
    session: Arc<Mutex<Session>>,
    built_for: u64,
}

impl SessionLease {
    pub(super) fn acquire(
        build: impl FnMut() -> Result<(Arc<Mutex<Session>>, u64), SessionBuildError>,
    ) -> Result<Self, SessionBuildError> {
        let (session, built_for) = POOL.acquire(ep_settings_generation, build)?;
        Ok(Self { session, built_for })
    }

    pub(super) fn session(&self) -> &Arc<Mutex<Session>> {
        &self.session
    }
}

impl Drop for SessionLease {
    fn drop(&mut self) {
        POOL.give_back(
            Arc::clone(&self.session),
            self.built_for,
            ep_settings_generation(),
        );
    }
}
