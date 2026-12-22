//! Sampling stall watchdog: names a host call that never returns.
//!
//! Design notes: docs/backend/hifishifter-plugin/host/stall_watch.md

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// Maximum number of host calls in flight at once.
pub(crate) const STALL_SLOTS: usize = 64;

/// Default stall threshold in milliseconds. `HFS_STALL_MS` overrides it (`0` = watchdog off).
pub(crate) const DEFAULT_STALL_MS: u64 = 2000;

const SAMPLE_INTERVAL: Duration = Duration::from_millis(500);

/// A lock wait this long dumps the whole table (`[lock] thread=... waiting ... at ...`).
/// Shorter than the host-call threshold on purpose (see design notes).
const LOCK_STALL_THRESHOLD: Duration = Duration::from_secs(1);

/// One slot: one call in flight.
struct Slot {
    active: AtomicBool,
    /// Name as a `&'static str`: pointer + length in two atomics.
    name_ptr: AtomicUsize,
    name_len: AtomicUsize,
    /// Monotonic registration time (microseconds since `EPOCH`).
    started_us: AtomicU64,
    /// Serial of the registering thread (see `thread_serial`).
    thread: AtomicU64,
    /// Stage name most recently written by the caller (also a `&'static str`).
    marker_ptr: AtomicUsize,
    marker_len: AtomicUsize,
    /// Whether this entry was already reported (one line per call).
    reported: AtomicBool,
}

impl Slot {
    const fn new() -> Self {
        Self {
            active: AtomicBool::new(false),
            name_ptr: AtomicUsize::new(0),
            name_len: AtomicUsize::new(0),
            started_us: AtomicU64::new(0),
            thread: AtomicU64::new(0),
            marker_ptr: AtomicUsize::new(0),
            marker_len: AtomicUsize::new(0),
            reported: AtomicBool::new(false),
        }
    }
}

#[allow(clippy::declare_interior_mutable_const)]
const EMPTY_SLOT: Slot = Slot::new();

static SLOTS: [Slot; STALL_SLOTS] = [EMPTY_SLOT; STALL_SLOTS];

/// Process start instant: all time readings are microseconds relative to it.
static EPOCH: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

/// Sentinel for "threshold not initialised". It cannot be 0, which is a legal value (off).
const THRESHOLD_UNSET: u64 = u64::MAX;

/// Stall threshold (microseconds, 0 = off).
static THRESHOLD_US: AtomicU64 = AtomicU64::new(THRESHOLD_UNSET);

fn epoch() -> Instant {
    *EPOCH.get_or_init(Instant::now)
}

/// Stall threshold. Read from `HFS_STALL_MS` on first call, then a single atomic read.
pub(crate) fn stall_threshold() -> Option<Duration> {
    let micros = THRESHOLD_US.load(Ordering::Acquire);
    let micros = if micros == THRESHOLD_UNSET {
        let millis = std::env::var("HFS_STALL_MS")
            .ok()
            .and_then(|value| value.trim().parse::<u64>().ok())
            .unwrap_or(DEFAULT_STALL_MS);
        let micros = millis.saturating_mul(1000);
        THRESHOLD_US.store(micros, Ordering::Release);
        micros
    } else {
        micros
    };
    (micros > 0).then(|| Duration::from_micros(micros))
}

#[cfg(test)]
pub(crate) fn set_stall_threshold_for_test(threshold: Duration) {
    THRESHOLD_US.store(threshold.as_micros() as u64, Ordering::Release);
}

thread_local! {
    /// Slot index of this thread's innermost call in flight (`usize::MAX` = none).
    static CURRENT: Cell<usize> = const { Cell::new(usize::MAX) };
    /// Stable serial of this thread (lives as long as `std::thread::ThreadId`, fits an atomic).
    static SERIAL: u64 = next_serial();
}

static NEXT_SERIAL: AtomicU64 = AtomicU64::new(1);

fn next_serial() -> u64 {
    NEXT_SERIAL.fetch_add(1, Ordering::AcqRel)
}

/// This thread's serial (only used to tell threads apart in logs).
pub(crate) fn thread_serial() -> u64 {
    SERIAL.with(|serial| *serial)
}

/// Split a `&'static str` into a shape two atomics can hold.
fn split(text: &'static str) -> (usize, usize) {
    (text.as_ptr() as usize, text.len())
}

/// Restore a `&'static str` from two atomics.
///
/// # Safety
/// Pointer and length are only written by `split`, which accepts only `&'static str`, so the
/// restored slice points at bytes valid for the whole process lifetime.
unsafe fn join(ptr: usize, len: usize) -> &'static str {
    if ptr == 0 {
        return "";
    }
    // SAFETY: see the function docs.
    unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(ptr as *const u8, len)) }
}

/// A call in flight as observed by the watchdog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StalledCall {
    pub name: &'static str,
    pub marker: &'static str,
    pub thread: u64,
    pub elapsed: Duration,
}

/// A host call in flight. Returns its slot on `Drop`. Kept apart from `HostCallGuard`
/// (see design notes).
pub(crate) struct StallTicket {
    slot: usize,
    previous: usize,
    enabled: bool,
}

impl StallTicket {
    /// Register a call in flight. With the watchdog off this is one atomic read.
    pub(crate) fn enter(name: &'static str) -> Self {
        let previous = CURRENT.with(|current| current.get());
        if stall_threshold().is_none() {
            return Self {
                slot: usize::MAX,
                previous,
                enabled: false,
            };
        }
        let mut chosen = usize::MAX;
        for (index, slot) in SLOTS.iter().enumerate() {
            if slot
                .active
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                let (ptr, len) = split(name);
                slot.name_ptr.store(ptr, Ordering::Release);
                slot.name_len.store(len, Ordering::Release);
                slot.marker_ptr.store(0, Ordering::Release);
                slot.marker_len.store(0, Ordering::Release);
                slot.thread.store(thread_serial(), Ordering::Release);
                slot.reported.store(false, Ordering::Release);
                let started = epoch().elapsed().as_micros() as u64;
                slot.started_us.store(started, Ordering::Release);
                chosen = index;
                break;
            }
        }
        if chosen != usize::MAX {
            CURRENT.with(|current| current.set(chosen));
            ensure_watchdog();
        }
        Self {
            slot: chosen,
            previous,
            enabled: chosen != usize::MAX,
        }
    }

    /// Whether this thread has a writable slot right now (fast check for `mark`).
    fn current_slot() -> Option<usize> {
        let index = CURRENT.with(|current| current.get());
        (index != usize::MAX).then_some(index)
    }
}

impl Drop for StallTicket {
    fn drop(&mut self) {
        CURRENT.with(|current| current.set(self.previous));
        if !self.enabled {
            return;
        }
        SLOTS[self.slot].active.store(false, Ordering::Release);
    }
}

/// Record which stage this thread's current host call has reached.
///
/// Cost: one TLS read, plus two atomic writes only when a slot exists. Allowed on any path,
/// including a future audio thread.
pub(crate) fn mark(stage: &'static str) {
    let Some(index) = StallTicket::current_slot() else {
        return;
    };
    let (ptr, len) = split(stage);
    let slot = &SLOTS[index];
    slot.marker_ptr.store(ptr, Ordering::Release);
    slot.marker_len.store(len, Ordering::Release);
}

/// Scan the table and return the **first** call in flight past the threshold. Pure read, so
/// tests can pin the criterion without a log backend.
pub(crate) fn stalled(threshold: Duration) -> Option<StalledCall> {
    scan(threshold).next()
}

/// Scan the table and yield **all** calls in flight past the threshold, in slot order.
fn scan(threshold: Duration) -> impl Iterator<Item = StalledCall> {
    let now = epoch().elapsed().as_micros() as u64;
    SLOTS.iter().filter_map(move |slot| {
        if !slot.active.load(Ordering::Acquire) {
            return None;
        }
        let started = slot.started_us.load(Ordering::Acquire);
        let elapsed_us = now.saturating_sub(started);
        if elapsed_us < threshold.as_micros() as u64 {
            return None;
        }
        // SAFETY: both pointers are only written by `split` (`&'static str`).
        let (name, marker) = unsafe {
            (
                join(
                    slot.name_ptr.load(Ordering::Acquire),
                    slot.name_len.load(Ordering::Acquire),
                ),
                join(
                    slot.marker_ptr.load(Ordering::Acquire),
                    slot.marker_len.load(Ordering::Acquire),
                ),
            )
        };
        Some(StalledCall {
            name,
            marker: if marker.is_empty() { "?" } else { marker },
            thread: slot.thread.load(Ordering::Acquire),
            elapsed: Duration::from_micros(elapsed_us),
        })
    })
}

/// Test only: find a call in flight by name, so parallel tests only see their own slots.
#[cfg(test)]
pub(crate) fn stalled_named(name: &str, threshold: Duration) -> Option<StalledCall> {
    scan(threshold).find(|call| call.name == name)
}

/// Mark this call as reported (one line per call).
fn note_reported(call: StalledCall) -> bool {
    for slot in SLOTS.iter() {
        if !slot.active.load(Ordering::Acquire) {
            continue;
        }
        let (ptr, len) = split(call.name);
        if slot.name_ptr.load(Ordering::Acquire) == ptr
            && slot.name_len.load(Ordering::Acquire) == len
            && slot.thread.load(Ordering::Acquire) == call.thread
        {
            return !slot.reported.swap(true, Ordering::AcqRel);
        }
    }
    false
}

/// Start the watchdog thread (once only).
fn ensure_watchdog() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let spawned = std::thread::Builder::new()
            .name("hfs-stall-watch".to_owned())
            .spawn(|| loop {
                std::thread::sleep(SAMPLE_INTERVAL);
                // Lock waits are checked before host calls: a held lock is not a host call and
                // is not in the table. `lock_watch` registers before blocking.
                let lock_stalled =
                    hifishifter_plugin_core::lock_watch::dump_if_stalled(LOCK_STALL_THRESHOLD);
                if lock_stalled {
                    crate::diagnostics::flush_writer_soon();
                }
                let Some(threshold) = stall_threshold() else {
                    continue;
                };
                while let Some(call) = stalled(threshold) {
                    if !note_reported(call) {
                        break;
                    }
                    // Error level: this is a verdict that the process is losing responsiveness.
                    log::error!(
                        "[host] STALL {} for {}ms on thread {} at marker={}",
                        call.name,
                        call.elapsed.as_millis(),
                        call.thread,
                        call.marker
                    );
                    // Flush to disk: the last stretch before a hang is the most valuable and the
                    // 64 KiB buffer would swallow it.
                    crate::diagnostics::flush_writer_soon();
                }
            });
        if let Err(error) = spawned {
            log::warn!("[host] the stall watchdog could not start: {error}");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Invariant: a call that never returns is named by the watchdog with its last stage.
    #[test]
    fn stall_watchdog_names_the_site() {
        set_stall_threshold_for_test(Duration::from_millis(30));
        let ticket = StallTicket::enter("test.stall");
        mark("prepare_renderers");
        std::thread::sleep(Duration::from_millis(80));
        let call =
            stalled_named("test.stall", Duration::from_millis(30)).expect("这次调用必须被判成停滞");
        assert_eq!(call.name, "test.stall");
        assert_eq!(call.marker, "prepare_renderers");
        assert!(call.elapsed >= Duration::from_millis(30));
        drop(ticket);
        // Once returned, the call is no longer in flight.
        assert!(
            stalled_named("test.stall", Duration::from_millis(30)).is_none(),
            "归还的调用不得再被点名"
        );
    }

    /// With the watchdog off nothing is registered or judged.
    #[test]
    fn a_disabled_watchdog_registers_nothing() {
        set_stall_threshold_for_test(Duration::ZERO);
        let _ticket = StallTicket::enter("test.disabled");
        std::thread::sleep(Duration::from_millis(20));
        assert!(stalled_named("test.disabled", Duration::from_millis(1)).is_none());
    }

    /// `mark` is a safe no-op without a slot (the audio thread reaches it too).
    #[test]
    fn mark_without_a_ticket_is_a_no_op() {
        set_stall_threshold_for_test(Duration::from_millis(10));
        mark("nowhere");
        assert!(stalled_named("nowhere", Duration::from_millis(1)).is_none());
    }

    /// Nested registration: after the inner call returns, the outer slot is still in flight.
    #[test]
    fn nested_tickets_keep_the_outer_call_visible() {
        set_stall_threshold_for_test(Duration::from_millis(10));
        let outer = StallTicket::enter("test.outer");
        mark("outer.stage");
        {
            let _inner = StallTicket::enter("test.inner");
            mark("inner.stage");
        }
        std::thread::sleep(Duration::from_millis(40));
        let call = stalled_named("test.outer", Duration::from_millis(10)).expect("外层仍在飞");
        assert_eq!(call.marker, "outer.stage", "内层归还后标记必须回到外层");
        drop(outer);
    }
}
