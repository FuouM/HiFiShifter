//! Lock poison recovery, slow-lock `[lock]` diagnostics and lock-rank checks.
//!
//! Design notes: docs/backend/hifishifter-plugin-core/sync.md

use crate::lock_watch::LockWait;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// A lock wait this long counts as slow (one `[lock]` line).
const SLOW_LOCK_WAIT: Duration = Duration::from_millis(50);

/// Minimum interval between reports from the same site.
const SLOW_LOCK_REPORT_FLOOR: Duration = Duration::from_secs(1);

/// Name of the `document.transaction` lock (one shared key for `[lock]` readings).
pub const DOCUMENT_TRANSACTION: &str = "document.transaction";

/// Acquisition order of the document locks (smaller = further out); must match the real
/// nesting in `DocumentSession` (`render/document.rs`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum LockRank {
    /// Outermost: short geometry/edit transactions.
    Transaction,
    /// Edit state; taken before the timeline in workspace view/snapshot.
    Edits,
    /// Document timeline snapshot.
    Timeline,
    /// Host inventory (`ui_tracks`).
    UiTracks,
    /// Region key to item GUID map (`region_items`).
    RegionItems,
}

impl LockRank {
    /// Stable lock name (for `[lock]` readings and violation verdicts).
    pub fn name(self) -> &'static str {
        match self {
            LockRank::Transaction => DOCUMENT_TRANSACTION,
            LockRank::Timeline => "document.timeline",
            LockRank::Edits => "document.edits",
            LockRank::UiTracks => "document.ui_tracks",
            LockRank::RegionItems => "document.region_items",
        }
    }
}

/// Poison-recovering version of `Mutex::lock`.
pub trait MutexExt<T> {
    /// Takes the lock; recovers the inner data from a poisoned lock instead of panicking.
    #[track_caller]
    fn lock_or_recover(&self) -> MutexGuard<'_, T>;

    /// Like [`MutexExt::lock_or_recover`], with a stable name and a [`LockRank`]; mandatory
    /// for locks in the document lock order.
    #[track_caller]
    fn lock_or_recover_named(&self, name: &'static str, rank: LockRank) -> RankedGuard<'_, T>;

    /// Like [`MutexExt::lock_or_recover`], named by and ordered by [`LockRank`].
    #[track_caller]
    fn lock_or_recover_ranked(&self, rank: LockRank) -> RankedGuard<'_, T>;

    /// Takes the lock and reports whether it recovered from poisoning (`true` = data may be
    /// half-written). Host-affecting read-modify-write paths MUST abandon the operation.
    fn lock_or_recover_checked(&self) -> (MutexGuard<'_, T>, bool);

    /// Like [`MutexExt::lock_or_recover_checked`], plus lock-order registration (WP-5).
    #[track_caller]
    fn lock_or_recover_checked_ranked(&self, rank: LockRank) -> (RankedGuard<'_, T>, bool);
}

impl<T> MutexExt<T> for Mutex<T> {
    #[track_caller]
    fn lock_or_recover(&self) -> MutexGuard<'_, T> {
        blocking_lock(self, "mutex")
    }

    #[track_caller]
    fn lock_or_recover_named(&self, name: &'static str, rank: LockRank) -> RankedGuard<'_, T> {
        ranked_lock(self, name, rank)
    }

    #[track_caller]
    fn lock_or_recover_ranked(&self, rank: LockRank) -> RankedGuard<'_, T> {
        ranked_lock(self, rank.name(), rank)
    }

    #[track_caller]
    fn lock_or_recover_checked_ranked(&self, rank: LockRank) -> (RankedGuard<'_, T>, bool) {
        let site = std::panic::Location::caller();
        ranks::enter(rank, rank.name(), site);
        let (inner, recovered) = self.lock_or_recover_checked();
        (RankedGuard { inner, rank }, recovered)
    }

    #[track_caller]
    fn lock_or_recover_checked(&self) -> (MutexGuard<'_, T>, bool) {
        match self.try_lock() {
            Ok(guard) => (guard, false),
            Err(std::sync::TryLockError::Poisoned(poisoned)) => (poisoned.into_inner(), true),
            Err(std::sync::TryLockError::WouldBlock) => {
                let started = Instant::now();
                let site = std::panic::Location::caller();
                // Register BEFORE blocking (see `crate::lock_watch`).
                let wait = LockWait::enter("mutex", site.file(), site.line());
                let guard = self
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                // The blocking path must report poisoning too (`try_lock` hit `WouldBlock`).
                let recovered = self.is_poisoned();
                drop(wait);
                note_slow_lock("mutex", site, started.elapsed());
                (guard, recovered)
            }
        }
    }
}

/// The only blocking-acquire implementation: `try_lock`, else register, then block.
#[track_caller]
fn blocking_lock<'a, T>(mutex: &'a Mutex<T>, name: &'static str) -> MutexGuard<'a, T> {
    match mutex.try_lock() {
        Ok(guard) => guard,
        Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => {
            let started = Instant::now();
            let site = std::panic::Location::caller();
            let wait = LockWait::enter(name, site.file(), site.line());
            let guard = mutex
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            drop(wait);
            note_slow_lock(name, site, started.elapsed());
            guard
        }
    }
}

/// Checks the rank order BEFORE blocking, then acquires. Debug builds panic; release logs.
#[track_caller]
fn ranked_lock<'a, T>(
    mutex: &'a Mutex<T>,
    name: &'static str,
    rank: LockRank,
) -> RankedGuard<'a, T> {
    let site = std::panic::Location::caller();
    ranks::enter(rank, name, site);
    let inner = blocking_lock(mutex, name);
    RankedGuard { inner, rank }
}

/// Guard that pops this thread's rank stack on `Drop`; otherwise like `MutexGuard`.
pub struct RankedGuard<'a, T> {
    inner: MutexGuard<'a, T>,
    rank: LockRank,
}

impl<T> std::ops::Deref for RankedGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.inner
    }
}

impl<T> std::ops::DerefMut for RankedGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.inner
    }
}

impl<T> Drop for RankedGuard<'_, T> {
    fn drop(&mut self) {
        ranks::leave(self.rank);
    }
}

/// Ordered locks held by this thread; out-of-order release is allowed.
mod ranks {
    use super::LockRank;
    use std::cell::RefCell;

    thread_local! {
        static HELD: RefCell<Vec<LockRank>> = const { RefCell::new(Vec::new()) };
    }

    pub(super) fn enter(
        rank: LockRank,
        name: &'static str,
        site: &'static std::panic::Location<'static>,
    ) {
        HELD.with(|held| {
            let mut held = held.borrow_mut();
            if let Some(&outer) = held.last() {
                if rank < outer {
                    let message = format!(
                        "[lock] order violation: taking {name} (rank {rank:?}) while holding {:?} at {}:{} on thread {}",
                        outer,
                        site.file(),
                        site.line(),
                        super::thread_label(),
                    );
                    if cfg!(debug_assertions) {
                        panic!("{message}");
                    } else {
                        log::warn!("{message}");
                    }
                }
            }
            held.push(rank);
        });
    }

    pub(super) fn leave(rank: LockRank) {
        HELD.with(|held| {
            let mut held = held.borrow_mut();
            if let Some(position) = held.iter().rposition(|&held| held == rank) {
                held.remove(position);
            }
        });
    }
}

/// Like [`try_lock_or_recover`], with a [`LockRank`] order check.
#[track_caller]
pub fn try_lock_or_recover_ranked<T>(
    mutex: &Mutex<T>,
    rank: LockRank,
) -> Option<RankedGuard<'_, T>> {
    let site = std::panic::Location::caller();
    match mutex.try_lock() {
        Ok(inner) => {
            ranks::enter(rank, rank.name(), site);
            Some(RankedGuard { inner, rank })
        }
        Err(std::sync::TryLockError::Poisoned(poisoned)) => {
            ranks::enter(rank, rank.name(), site);
            Some(RankedGuard {
                inner: poisoned.into_inner(),
                rank,
            })
        }
        Err(std::sync::TryLockError::WouldBlock) => None,
    }
}

/// Writes one `[lock]` reading when a lock wait was slow (site, duration, thread).
fn note_slow_lock(
    name: &'static str,
    site: &'static std::panic::Location<'static>,
    waited: Duration,
) {
    if waited < SLOW_LOCK_WAIT || !should_report(site) {
        return;
    }
    log::warn!(
        "[lock] waited {} ms for {name} at {}:{} on thread {}{}",
        waited.as_millis(),
        site.file(),
        site.line(),
        thread_label(),
        wait_verdict(),
    );
}

/// Verdict suffix of a `[lock]` line, chosen by the injected thread-role probe.
fn wait_verdict() -> &'static str {
    match lock_thread_role() {
        // A long critical section on a host thread is the defect itself (holds the pump).
        Some(_) => " (host thread: a critical section that spans a host call is a defect)",
        None => " (not a host thread: this wait only costs latency)",
    }
}

/// Probe injected by the plugin: role name if this is a host thread, `None` otherwise.
pub type ThreadRoleProbe = fn() -> Option<&'static str>;

static THREAD_ROLE_PROBE: std::sync::OnceLock<ThreadRoleProbe> = std::sync::OnceLock::new();

/// Installs the "is this a host thread" probe (the plugin calls it once at startup).
pub fn set_lock_thread_role(probe: ThreadRoleProbe) {
    let _ = THREAD_ROLE_PROBE.set(probe);
}

fn lock_thread_role() -> Option<&'static str> {
    THREAD_ROLE_PROBE.get().copied().and_then(|probe| probe())
}

/// Current thread name (`unnamed` if none); slow path only.
fn thread_label() -> String {
    std::thread::current()
        .name()
        .unwrap_or("unnamed")
        .to_owned()
}

/// The same lock site reports at most once per `SLOW_LOCK_REPORT_FLOOR`.
fn should_report(site: &'static std::panic::Location<'static>) -> bool {
    use std::sync::OnceLock;
    type LastSeen = std::sync::Mutex<std::collections::HashMap<usize, Instant>>;
    static LAST: OnceLock<LastSeen> = OnceLock::new();
    let last = LAST.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    let key = (site.file().as_ptr() as usize) ^ (site.line() as usize).wrapping_mul(31);
    let now = Instant::now();
    let mut map = last.lock().unwrap_or_else(|error| error.into_inner());
    match map.get(&key) {
        Some(at) if now.duration_since(*at) < SLOW_LOCK_REPORT_FLOOR => false,
        _ => {
            map.insert(key, now);
            true
        }
    }
}

/// Takes the lock and records that this thread holds it; a re-entry panics naming both
/// lines. Books are kept only under `debug_assertions`.
#[track_caller]
pub fn lock_tracked<T>(mutex: &Mutex<T>) -> TrackedGuard<'_, T> {
    let key = mutex as *const Mutex<T> as usize;
    #[cfg(debug_assertions)]
    let site = std::panic::Location::caller();
    #[cfg(debug_assertions)]
    {
        if let Some(first) = tracker::enter(key, site) {
            panic!(
                "reentrant lock: this thread has taken it at {}:{} and is taking it again at {}:{}",
                first.file(),
                first.line(),
                site.file(),
                site.line()
            );
        }
    }
    let inner = mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    TrackedGuard {
        inner,
        key,
        #[cfg(debug_assertions)]
        site,
        // Timed after acquisition: "how long I held it", not "how long I waited".
        #[cfg(debug_assertions)]
        since: Instant::now(),
    }
}

/// Guard of `lock_tracked`; settles the books on `Drop`.
pub struct TrackedGuard<'a, T> {
    inner: MutexGuard<'a, T>,
    /// Bookkeeping key (address of the mutex).
    key: usize,
    /// Acquisition site (debug builds only).
    #[cfg(debug_assertions)]
    site: &'static std::panic::Location<'static>,
    /// Time the lock was acquired (debug builds only; for the "held for" reading).
    #[cfg(debug_assertions)]
    since: Instant,
}

impl<T> std::ops::Deref for TrackedGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.inner
    }
}

impl<T> std::ops::DerefMut for TrackedGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.inner
    }
}

impl<T> Drop for TrackedGuard<'_, T> {
    fn drop(&mut self) {
        #[cfg(debug_assertions)]
        {
            // Holding a lock too long is a defect: log who, how long, which line.
            let held = self.since.elapsed();
            if held >= SLOW_LOCK_WAIT {
                // Same verdict as the waiting line (see `wait_verdict`).
                log::warn!(
                    "[lock] held a mutex for {} ms at {}:{} on thread {}{}",
                    held.as_millis(),
                    self.site.file(),
                    self.site.line(),
                    thread_label(),
                    wait_verdict(),
                );
            }
            tracker::leave(self.key);
        }
        let _ = self.key;
    }
}

#[cfg(debug_assertions)]
mod tracker {
    use std::cell::RefCell;
    use std::collections::HashMap;

    thread_local! {
        /// Locks this thread holds now, mapped to the site that first took each.
        static HELD: RefCell<HashMap<usize, &'static std::panic::Location<'static>>> =
            RefCell::new(HashMap::new());
    }

    /// Registers; if already present, returns the FIRST site unchanged (the caller names it).
    pub(super) fn enter(
        key: usize,
        site: &'static std::panic::Location<'static>,
    ) -> Option<&'static std::panic::Location<'static>> {
        HELD.with(|held| held.borrow_mut().insert(key, site))
    }

    pub(super) fn leave(key: usize) {
        HELD.with(|held| {
            held.borrow_mut().remove(&key);
        });
    }
}

/// Poison-recovering `Mutex::try_lock`: `None` when contended. Audio thread: use this, never
/// a blocking `lock`.
pub fn try_lock_or_recover<T>(mutex: &Mutex<T>) -> Option<MutexGuard<'_, T>> {
    match mutex.try_lock() {
        Ok(guard) => Some(guard),
        Err(std::sync::TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
        Err(std::sync::TryLockError::WouldBlock) => None,
    }
}

#[cfg(test)]
mod tests;
