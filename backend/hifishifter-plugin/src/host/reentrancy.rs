//! Reentrancy guard and watchdog for host calls.
//!
//! Design notes: docs/backend/hifishifter-plugin/host/reentrancy.md

use super::stall_watch::{mark, StallTicket};
use hifishifter_plugin_core::sync::MutexExt;
use std::cell::Cell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

thread_local! {
    /// Nesting depth of host calls on this thread (0 = not inside a host call).
    static HOST_CALL_DEPTH: Cell<u32> = const { Cell::new(0) };
}

/// A host call longer than this is logged: with the host UI thread held for 2 s users already
/// feel a stall.
const HOST_CALL_WARN: Duration = Duration::from_millis(2000);

/// An ARA callback longer than this deserves a Debug line: **we ate most of an audio block**
/// (512 frames at 48 kHz = 10.7 ms). Why 8 ms: see design notes.
const ARA_CALLBACK_NOTE: Duration = Duration::from_millis(8);

/// Crossing this tier escalates to Info: the host starts dropping messages / frames.
const ARA_CALLBACK_SLOW: Duration = Duration::from_millis(50);

/// Crossing this tier escalates to Warn: Windows may paint the window as "not responding".
const ARA_CALLBACK_STALL: Duration = Duration::from_millis(250);

/// Minimum gap between Debug readings of the same callback class (self-throttle). Why not
/// the 10 s `emit_limited_key` window: see design notes.
const ARA_CALLBACK_NOTE_GAP: Duration = Duration::from_millis(100);

/// Time of the last Debug reading per callback class (a table, so classes do not squeeze
/// each other out).
static CALLBACK_NOTE_AT: OnceLock<Mutex<HashMap<&'static str, Instant>>> = OnceLock::new();

/// Stack of host callbacks currently executing (maintained by `AraCallbackGuard` enter/exit);
/// lets `host marshal timeout` be attributed to a callback.
static CALLBACK_STACK: OnceLock<Mutex<Vec<(&'static str, Instant)>>> = OnceLock::new();

/// Most recently completed host callback (name, elapsed milliseconds).
static LAST_CALLBACK: OnceLock<Mutex<Option<(&'static str, u64)>>> = OnceLock::new();

fn callback_stack() -> &'static Mutex<Vec<(&'static str, Instant)>> {
    CALLBACK_STACK.get_or_init(|| Mutex::new(Vec::new()))
}

fn last_callback_state() -> &'static Mutex<Option<(&'static str, u64)>> {
    LAST_CALLBACK.get_or_init(|| Mutex::new(None))
}

fn mark_callback_entered(name: &'static str) {
    callback_stack()
        .lock_or_recover()
        .push((name, Instant::now()));
}

fn mark_callback_finished(name: &'static str, elapsed: Duration) {
    {
        let mut stack = callback_stack().lock_or_recover();
        if let Some(position) = stack.iter().rposition(|(entry, _)| *entry == name) {
            stack.remove(position);
        }
    }
    let elapsed_ms = elapsed.as_millis().min(u64::MAX as u128) as u64;
    *last_callback_state().lock_or_recover() = Some((name, elapsed_ms));
}

/// Current host callback name and elapsed milliseconds (for `host marshal timeout`).
pub(crate) fn current_callback() -> Option<(&'static str, u64)> {
    let stack = callback_stack().lock_or_recover();
    stack
        .last()
        .map(|(name, started)| (*name, started.elapsed().as_millis() as u64))
}

/// Most recently completed host callback (name, elapsed milliseconds).
pub(crate) fn last_completed_callback() -> Option<(&'static str, u64)> {
    *last_callback_state().lock_or_recover()
}

/// Summary window for the **cumulative** time per ARA callback class: count / total / max per
/// name in fixed buckets, one `[ara] callback total ...` line per window.
const CALLBACK_TOTAL_WINDOW: Duration = Duration::from_secs(5);

/// Fixed callback bucket names (16). Unknown names fall into the last slot, `other`.
const CALLBACK_BUCKET_NAMES: [&str; 16] = [
    "begin_editing",
    "end_editing",
    "create_playback_region",
    "update_playback_region",
    "destroy_playback_region",
    "setActive",
    "getState",
    "setState",
    "count_playback_regions",
    "begin_editing_skips",
    "end_editing_skips",
    "audio_source_samples_access",
    "audio_source_read",
    "audio_modification",
    "other",
    "unknown",
];

struct CallbackBucket {
    count: AtomicU64,
    total_ns: AtomicU64,
    max_ns: AtomicU64,
}

impl CallbackBucket {
    const fn new() -> Self {
        Self {
            count: AtomicU64::new(0),
            total_ns: AtomicU64::new(0),
            max_ns: AtomicU64::new(0),
        }
    }
}

static CALLBACK_BUCKETS: [CallbackBucket; 16] = [
    CallbackBucket::new(),
    CallbackBucket::new(),
    CallbackBucket::new(),
    CallbackBucket::new(),
    CallbackBucket::new(),
    CallbackBucket::new(),
    CallbackBucket::new(),
    CallbackBucket::new(),
    CallbackBucket::new(),
    CallbackBucket::new(),
    CallbackBucket::new(),
    CallbackBucket::new(),
    CallbackBucket::new(),
    CallbackBucket::new(),
    CallbackBucket::new(),
    CallbackBucket::new(),
];
static CALLBACK_TOTAL_CLOCK: OnceLock<Instant> = OnceLock::new();
static CALLBACK_TOTAL_LAST_FLUSH_MS: AtomicU64 = AtomicU64::new(0);

fn callback_bucket_index(name: &str) -> usize {
    CALLBACK_BUCKET_NAMES
        .iter()
        .position(|known| *known == name)
        .unwrap_or(14)
}

/// Record one ARA callback's duration (cumulative ledger; independent of per-call thresholds).
pub(crate) fn note_callback_total(name: &'static str, elapsed: Duration) {
    let index = callback_bucket_index(name);
    let ns = elapsed.as_nanos().min(u64::MAX as u128) as u64;
    let bucket = &CALLBACK_BUCKETS[index];
    bucket.count.fetch_add(1, Ordering::Relaxed);
    bucket.total_ns.fetch_add(ns, Ordering::Relaxed);
    let mut current = bucket.max_ns.load(Ordering::Relaxed);
    while ns > current {
        match bucket
            .max_ns
            .compare_exchange_weak(current, ns, Ordering::Relaxed, Ordering::Relaxed)
        {
            Ok(_) => break,
            Err(observed) => current = observed,
        }
    }
    let clock = CALLBACK_TOTAL_CLOCK.get_or_init(Instant::now);
    let now_ms = clock.elapsed().as_millis() as u64;
    let previous = CALLBACK_TOTAL_LAST_FLUSH_MS.load(Ordering::Relaxed);
    if now_ms.saturating_sub(previous) < CALLBACK_TOTAL_WINDOW.as_millis() as u64 {
        return;
    }
    if CALLBACK_TOTAL_LAST_FLUSH_MS
        .compare_exchange(previous, now_ms, Ordering::AcqRel, Ordering::Relaxed)
        .is_err()
    {
        return;
    }
    for (i, bucket) in CALLBACK_BUCKETS.iter().enumerate() {
        let count = bucket.count.swap(0, Ordering::AcqRel);
        if count == 0 {
            continue;
        }
        let total = bucket.total_ns.swap(0, Ordering::AcqRel);
        let max = bucket.max_ns.swap(0, Ordering::AcqRel);
        log::info!(
            "[ara] callback total name={} n={count} total_ms={:.1} max_ms={:.1} thread={:?}",
            CALLBACK_BUCKET_NAMES[i],
            total as f64 / 1_000_000.0,
            max as f64 / 1_000_000.0,
            std::thread::current().id()
        );
    }
}

/// Watchdog switch (environment variable `HFS_HOST_WATCHDOG=0` turns it off). Read through a
/// `OnceLock`, so it is one atomic read on audio and host threads.
pub(crate) fn watchdog_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        !std::env::var("HFS_HOST_WATCHDOG").is_ok_and(|value| value == "0" || value == "false")
    })
}

/// RAII guard of one host call. It makes "this thread is inside a host call" readable and
/// times the call on exit. It does **not** forbid reentrancy; callbacks only need to
/// **know** they are reentered.
pub(crate) struct HostCallGuard {
    kind: &'static str,
    started: Instant,
    /// Registers in the stall table so a call that never returns is visible; registration and
    /// return share this one lifetime.
    _stall: StallTicket,
}

impl HostCallGuard {
    /// Enter a host call. `kind` is both the log name and the watchdog's throttle key.
    pub(crate) fn enter(kind: &'static str) -> Self {
        HOST_CALL_DEPTH.with(|depth| depth.set(depth.get().saturating_add(1)));
        Self {
            kind,
            started: Instant::now(),
            _stall: StallTicket::enter(kind),
        }
    }

    /// Stage this call has reached (written into the stall watchdog's table). A method so a
    /// marker cannot be written without holding the guard.
    #[allow(dead_code)]
    pub(crate) fn mark(&self, stage: &'static str) {
        mark(stage);
    }
}

impl Drop for HostCallGuard {
    fn drop(&mut self) {
        HOST_CALL_DEPTH.with(|depth| depth.set(depth.get().saturating_sub(1)));
        // Time only at the outermost level: inner time is already included in the outer one.
        if HOST_CALL_DEPTH.with(Cell::get) > 0 {
            return;
        }
        let elapsed = self.started.elapsed();
        if elapsed < HOST_CALL_WARN || !watchdog_enabled() {
            return;
        }
        hifishifter_kernel::log_limiter::emit_limited_key(
            log::Level::Warn,
            "host.call.exceeded",
            format_args!(
                "[host] call {} took {}ms on thread {:?}; the host UI thread was blocked for that long",
                self.kind,
                elapsed.as_millis(),
                std::thread::current().id()
            ),
        );
    }
}

/// Whether this thread is inside a host call. Direction: **yes => must not wait**; anything
/// that blocks on another thread (`wait_idle_until`, `on_host`, cross-thread waits with
/// unknown lock order) must give way to this check.
pub(crate) fn in_host_call() -> bool {
    HOST_CALL_DEPTH.with(Cell::get) > 0
}

/// Whether this thread is a host thread in **any** sense (inside a host call, or carrying a
/// host thread role). Every entry that **waits** should use this one; do not widen
/// `in_host_call` instead (`kick_peaks` depends on the exact one; see design notes).
pub(crate) fn on_host_thread() -> bool {
    in_host_call() || crate::host::thread_mark::host_thread_role().is_some()
}

/// RAII guard of one ARA callback (same shape as `HostCallGuard`, separate threshold and
/// throttle key, so "we are slow" and "the host is slow" stay distinguishable).
pub(crate) struct AraCallbackGuard {
    name: &'static str,
    started: Instant,
    /// Same as in `HostCallGuard`: ARA callbacks are the path that lets us hold the host
    /// main thread.
    _stall: StallTicket,
}

impl AraCallbackGuard {
    pub(crate) fn enter(name: &'static str) -> Self {
        mark_callback_entered(name);
        Self {
            name,
            started: Instant::now(),
            _stall: StallTicket::enter(name),
        }
    }

    /// Stage this callback has reached (written into the stall watchdog's table).
    #[allow(dead_code)]
    pub(crate) fn mark(&self, stage: &'static str) {
        mark(stage);
    }
}

impl Drop for AraCallbackGuard {
    fn drop(&mut self) {
        let elapsed = self.started.elapsed();
        mark_callback_finished(self.name, elapsed);
        // Always record the cumulative ledger: see CALLBACK_TOTAL_WINDOW.
        note_callback_total(self.name, elapsed);
        if !watchdog_enabled() {
            return;
        }
        if elapsed < ARA_CALLBACK_NOTE {
            return;
        }
        // Three tiers: 8 ms = we ate half an audio block, 50 ms = the host drops messages,
        // 250 ms = the window is painted "not responding".
        let (level, tier) = if elapsed >= ARA_CALLBACK_STALL {
            (log::Level::Warn, "stall")
        } else if elapsed >= ARA_CALLBACK_SLOW {
            (log::Level::Info, "slow")
        } else {
            // Only this tier self-throttles: 50 ms and above are incidents and are always kept.
            if !callback_note_due(self.name) {
                return;
            }
            (log::Level::Debug, "note")
        };
        // The tier is part of the key so a lower tier cannot squeeze out a higher one.
        let key = match tier {
            "stall" => "ara.callback.stall",
            "slow" => "ara.callback.slow",
            _ => "ara.callback.note",
        };
        hifishifter_kernel::log_limiter::emit_limited_key(
            level,
            key,
            format_args!(
                "[ara] callback {} took {}ms on thread {:?} (tier={tier}); the host cannot pump while it runs",
                self.name,
                elapsed.as_millis(),
                std::thread::current().id()
            ),
        );
    }
}

/// Whether this callback class's Debug reading is due now (and record it as just reported).
/// Judging and recording stay in one function so no early return can leave the timestamp
/// unchanged.
fn callback_note_due(name: &'static str) -> bool {
    let table = CALLBACK_NOTE_AT.get_or_init(|| Mutex::new(HashMap::new()));
    let now = Instant::now();
    let mut table = table.lock_or_recover();
    match table.get(name) {
        Some(last) if now.duration_since(*last) < ARA_CALLBACK_NOTE_GAP => false,
        _ => {
            table.insert(name, now);
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Invariant: `in_host_call()` is true inside the guard and false after leaving it.
    #[test]
    fn a_guard_marks_the_thread_and_clears_on_drop() {
        assert!(!in_host_call());
        {
            let _guard = HostCallGuard::enter("test");
            assert!(in_host_call());
            {
                let _nested = HostCallGuard::enter("nested");
                assert!(in_host_call());
            }
            assert!(in_host_call(), "内层退出不得清掉外层的标记");
        }
        assert!(!in_host_call());
    }

    /// Invariant: a panic unwind also clears the marker (see design notes).
    #[test]
    fn a_panicking_host_call_still_clears_the_marker() {
        let outcome = std::panic::catch_unwind(|| {
            let _guard = HostCallGuard::enter("test");
            panic!("boom");
        });
        assert!(outcome.is_err());
        assert!(!in_host_call());
    }

    /// The marker is a per-thread fact: other threads are unaffected.
    #[test]
    fn the_marker_is_thread_local() {
        let _guard = HostCallGuard::enter("test");
        let seen = std::thread::spawn(in_host_call).join().unwrap();
        assert!(!seen, "别的线程不得继承宿主调用标记");
        assert!(in_host_call());
    }

    /// The ARA callback guard does not change the host-call marker (different facts).
    #[test]
    fn an_ara_callback_guard_does_not_mark_a_host_call() {
        let _callback = AraCallbackGuard::enter("test");
        assert!(!in_host_call());
    }
}
