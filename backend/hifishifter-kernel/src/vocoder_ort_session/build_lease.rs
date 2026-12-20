//! Global session build lease (single-flight build window), diagnostic runs and prewarm verdicts.
//!
//! Design notes: docs/backend/hifishifter-kernel/vocoder_ort_session/build_lease.md

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

/// Global single-flight session building (shared by Vocoder / FCPE / HNSEP): only one build
/// (creation + smoke test) at a time, implemented by the preemptible lease of
/// [`acquire_session_build_lock`]. DirectML device creation and first inference must not run
/// concurrently with other DML operations (both fatal concurrencies hang at the driver level).
/// A hang is bounded by the smoke timeout.
///
/// Discipline: while holding this lock never take a module's session container lock (container
/// locks stay at microsecond scale). Per module: quick container check (released) -> build +
/// smoke test under this lock -> container write-back.
///
/// Session build lease: holder ticket (0 = idle); the high bits hold the acquisition time (Unix
/// ms). Not a `Mutex` because a build thread can hang forever at the driver level, which would
/// block every build and render thread; a lease lets later requests preempt a holder far past
/// its lease and log it (see the docs page).
static BUILD_LEASE: OnceLock<AtomicU64> = OnceLock::new();
static LEASE_SEQ: AtomicU64 = AtomicU64::new(1);

/// A holder that has not released (and has no heartbeat progress) for this long is considered
/// stuck and may be preempted. Must bound "worst build + slowest single round" (see the docs
/// page); 240 s leaves 2x margin.
pub(super) const LEASE_STEAL_AFTER: std::time::Duration = std::time::Duration::from_secs(240);

pub(super) fn lease() -> &'static AtomicU64 {
    BUILD_LEASE.get_or_init(|| AtomicU64::new(0))
}

pub(super) fn now_ms() -> u64 {
    // Test hook: lease tests set the "holding duration" to any value to avoid really waiting for
    // the steal threshold. u64::MAX = "not taken over". Only `LEASE_SERIAL`-serialized tests write
    // it; production always uses the monotonic clock below.
    #[cfg(test)]
    {
        let faked = TEST_CLOCK_MS.load(Ordering::Relaxed);
        if faked != u64::MAX {
            return faked;
        }
    }
    process_start().elapsed().as_millis() as u64
}

/// Zero point of `now_ms()`. Tickets are process-local and never persisted, so a monotonic clock
/// is used: a forward clock jump (NTP) would inflate holding time past the steal threshold and
/// wrongly preempt a healthy holder.
fn process_start() -> &'static std::time::Instant {
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    START.get_or_init(std::time::Instant::now)
}

#[cfg(test)]
pub(super) static TEST_CLOCK_MS: AtomicU64 = AtomicU64::new(u64::MAX);

fn make_ticket() -> u64 {
    ((now_ms() & 0x0000_FFFF_FFFF_FFFF) << 16)
        | (LEASE_SEQ.fetch_add(1, Ordering::Relaxed) & 0xFFFF)
}

pub(super) fn ticket_ms(ticket: u64) -> u64 {
    ticket >> 16
}

thread_local! {
    /// Ticket held by this thread (0 = none): the re-entrancy criterion. A ticket and not a bool,
    /// because the lease can be preempted; the lease is re-entrant because diagnostic runs hold it
    /// for the whole run (see [`begin_diagnostic_run`]) and call build paths inside.
    static LEASE_HELD: Cell<u64> = const { Cell::new(0) };
}

/// Session build lease guard, released on `Drop`. The ticket's high-bit timestamp is mutable
/// (see [`Self::heartbeat`]), so it is a `Cell`: `Drop` must release with the current ticket.
pub struct SessionBuildLease {
    pub(super) ticket: Cell<u64>,
    /// Guard obtained by re-entry: the outer scope holds the lease and `Drop` does nothing.
    pub(super) nested: bool,
}

impl SessionBuildLease {
    /// Moves the "last progress" moment to now. Without it the steal threshold, which reads the
    /// acquisition time, would preempt a legitimate but slow holder (benchmarks take 31-134 s);
    /// with heartbeats "long running" and "stuck" are distinguishable.
    pub fn heartbeat(&self) {
        if self.nested {
            return;
        }
        loop {
            let stored = lease().load(Ordering::Acquire);
            // The lease no longer belongs to us (preempted / released): do not resurrect it.
            if stored != self.ticket.get() {
                return;
            }
            let refreshed = (now_ms() & 0x0000_FFFF_FFFF_FFFF) << 16 | (stored & 0xFFFF);
            if lease()
                .compare_exchange(stored, refreshed, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                self.ticket.set(refreshed);
                // Refresh the TLS re-entrancy criterion too: it stores the ticket itself, and a
                // stale one would make the next re-entry think the lease is gone.
                LEASE_HELD.with(|held| {
                    if held.get() == stored {
                        held.set(refreshed);
                    }
                });
                return;
            }
        }
    }
}

impl Drop for SessionBuildLease {
    fn drop(&mut self) {
        if self.nested {
            return;
        }
        let _ = lease().compare_exchange(self.ticket.get(), 0, Ordering::AcqRel, Ordering::Acquire);
        // Clear the TLS record only if it holds this guard's ticket: a guard may drop on another
        // thread, or this thread may already hold a newer ticket.
        LEASE_HELD.with(|held| {
            if held.get() == self.ticket.get() {
                held.set(0);
            }
        });
    }
}

/// The two kinds of session build failure: lease busy (transient) and everything else. A type
/// rather than a string: matching on error text was rejected by the structured-error gate
/// `check-ffi-guards.py` (see `scripts/checks/baseline-error-contains.txt`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionBuildError {
    /// The global build lease is taken (e.g. by a diagnostic run); waited `waited` in vain.
    Busy {
        /// How long it waited before giving up.
        waited: std::time::Duration,
    },
    /// Other failures (missing model, build failure, invalid config, ...); text is for logs/users.
    Failed(String),
}

impl std::fmt::Display for SessionBuildError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Busy { waited } => write!(
                f,
                "session build lock busy for {waited:?} (another build appears stuck)"
            ),
            Self::Failed(error) => f.write_str(error),
        }
    }
}

impl From<String> for SessionBuildError {
    fn from(error: String) -> Self {
        Self::Failed(error)
    }
}

impl From<&str> for SessionBuildError {
    fn from(error: &str) -> Self {
        Self::Failed(error.to_string())
    }
}

impl From<SessionBuildError> for String {
    fn from(error: SessionBuildError) -> String {
        error.to_string()
    }
}

/// Acquires the global session build lease with a bound (for each module's
/// `get_or_init_shared_session`): warns every 5 s while waiting; after `timeout` returns
/// [`SessionBuildError::Busy`] (that clip fails but the render pass continues and retries next
/// time); a holder past `LEASE_STEAL_AFTER` is preempted (ERROR log).
pub fn acquire_session_build_lock(
    timeout: std::time::Duration,
) -> Result<SessionBuildLease, SessionBuildError> {
    // Re-entry: this thread already holds it => return a non-releasing guard, never wait for
    // ourselves. TLS stores the ticket: if it was stolen (no match), clear the record and compete
    // normally (a bool criterion would hand out an unprotected guard).
    let held = LEASE_HELD.with(Cell::get);
    if held != 0 {
        if lease().load(Ordering::Acquire) == held {
            return Ok(SessionBuildLease {
                ticket: Cell::new(0),
                nested: true,
            });
        }
        LEASE_HELD.with(|held| held.set(0));
    }
    let started = std::time::Instant::now();
    let mut next_log = std::time::Duration::from_secs(5);
    loop {
        let ticket = make_ticket();
        match lease().compare_exchange(0, ticket, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => {
                if started.elapsed() > std::time::Duration::from_secs(1) {
                    log::warn!(
                        "ort_session: acquired the global session build lock after {:?} (a build was in progress)",
                        started.elapsed()
                    );
                }
                LEASE_HELD.with(|held| held.set(ticket));
                return Ok(SessionBuildLease {
                    ticket: Cell::new(ticket),
                    nested: false,
                });
            }
            Err(current) => {
                let held_ms = now_ms().saturating_sub(ticket_ms(current));
                if held_ms > LEASE_STEAL_AFTER.as_millis() as u64 {
                    log::error!(
                        "ort_session: session build lock has been held for {} ms (> {:?}) — the holder is stuck; \
                         stealing the lock so session builds can proceed",
                        held_ms,
                        LEASE_STEAL_AFTER
                    );
                    // Preempted successfully => this thread is the new holder and must hand out
                    // the guard. A `continue` here would see its own ticket next round, CAS(0, ..)
                    // would never succeed and the lease would be stuck on an ownerless ticket
                    // until restart.
                    if lease()
                        .compare_exchange(current, ticket, Ordering::AcqRel, Ordering::Acquire)
                        .is_ok()
                    {
                        LEASE_HELD.with(|held| held.set(ticket));
                        return Ok(SessionBuildLease {
                            ticket: Cell::new(ticket),
                            nested: false,
                        });
                    }
                    // CAS failed (released / taken by someone else) => fall to the timeout check
                    // and 50 ms sleep below, retry next round with fresh state.
                }
            }
        }
        if started.elapsed() >= timeout {
            log::error!(
                "ort_session: could not acquire the global session build lock within {timeout:?}; \
                 another session build appears to be stuck. Failing this request so rendering can continue."
            );
            return Err(SessionBuildError::Busy { waited: timeout });
        }
        if started.elapsed() >= next_log {
            log::warn!(
                "ort_session: waiting for the global session build lock ({:?} elapsed) — another build is in progress",
                started.elapsed()
            );
            next_log += std::time::Duration::from_secs(5);
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// One diagnostic run owns the session-build window exclusively (build + all timed inference).
/// Held for the whole run because both fatal concurrencies (see [`BUILD_LEASE`]) include the
/// inference phase; moving the benchmark to its own thread would turn a rare window into a
/// certain one (see the docs page).
pub struct DiagnosticRun {
    lease: SessionBuildLease,
}

impl DiagnosticRun {
    /// See [`SessionBuildLease::heartbeat`]: call it every round or two of inference.
    pub fn heartbeat(&self) {
        self.lease.heartbeat();
    }
}

/// Starts a diagnostic run, holding the session build lease for the whole run. Fails instead of
/// queueing (waiting two minutes silently is worse than saying one is already running).
pub fn begin_diagnostic_run(label: &'static str) -> Result<DiagnosticRun, String> {
    let lease = acquire_session_build_lock(std::time::Duration::from_secs(20))
        .map_err(|error| format!("another diagnostic is already running: {error}"))?;
    log::info!("ort_session: diagnostic '{label}' holds the session build lease");
    Ok(DiagnosticRun { lease })
}

/// Which prewarm failures do not mean "model unavailable". Prewarm results are cached in each
/// module's `PREWARM` and `is_available() == false` skips the render chain until restart, so a
/// lease timeout ("cannot build now") must not be recorded and may be retried.
pub fn prewarm_verdict(outcome: Result<(), SessionBuildError>) -> Option<Result<(), String>> {
    // Only "lease busy" counts: a diagnostic run holds the lease for its whole run, so prewarm
    // may time out on it ("cannot build now"). The criterion is a type match, not a string.
    let transient = matches!(&outcome, Err(SessionBuildError::Busy { .. }));
    if transient {
        log::info!(
            "[prewarm] session build deferred (a diagnostic is running); it will be built on demand"
        );
        None
    } else {
        Some(outcome.map_err(|error| error.to_string()))
    }
}
