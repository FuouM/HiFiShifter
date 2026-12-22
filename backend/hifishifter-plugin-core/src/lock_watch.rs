//! Lock waits registered BEFORE blocking, so a hang leaves something in the log.
//!
//! Design notes: docs/backend/hifishifter-plugin-core/lock_watch.md

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// Limit of in-flight lock waits; on overflow nothing is registered.
pub const LOCK_WAIT_SLOTS: usize = 32;

/// One in-flight lock wait; each `&'static str` is stored as two atomics (pointer, length).
struct Slot {
    active: AtomicBool,
    name_ptr: AtomicUsize,
    name_len: AtomicUsize,
    file_ptr: AtomicUsize,
    file_len: AtomicUsize,
    line: AtomicU64,
    thread: AtomicU64,
    /// Start of the wait, in microseconds since `EPOCH`.
    started_us: AtomicU64,
    /// Whether this wait was already reported (one line per wait).
    reported: AtomicBool,
}

impl Slot {
    const fn new() -> Self {
        Self {
            active: AtomicBool::new(false),
            name_ptr: AtomicUsize::new(0),
            name_len: AtomicUsize::new(0),
            file_ptr: AtomicUsize::new(0),
            file_len: AtomicUsize::new(0),
            line: AtomicU64::new(0),
            thread: AtomicU64::new(0),
            started_us: AtomicU64::new(0),
            reported: AtomicBool::new(false),
        }
    }
}

#[allow(clippy::declare_interior_mutable_const)]
const EMPTY_SLOT: Slot = Slot::new();

static SLOTS: [Slot; LOCK_WAIT_SLOTS] = [EMPTY_SLOT; LOCK_WAIT_SLOTS];

/// Process start; time readings are microseconds relative to it.
static EPOCH: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

fn epoch() -> Instant {
    *EPOCH.get_or_init(Instant::now)
}

static NEXT_SERIAL: AtomicU64 = AtomicU64::new(1);

thread_local! {
    /// Stable serial of this thread (to tell threads apart in logs).
    static SERIAL: u64 = NEXT_SERIAL.fetch_add(1, Ordering::AcqRel);
}

fn thread_serial() -> u64 {
    SERIAL.with(|serial| *serial)
}

/// Splits a `&'static str` into pointer and length.
fn split(text: &'static str) -> (usize, usize) {
    (text.as_ptr() as usize, text.len())
}

/// Rebuilds a `&'static str` from pointer and length.
///
/// # Safety
///
/// Both must come from `split` (a `&'static str`), so the bytes live for the whole process.
unsafe fn join(ptr: usize, len: usize) -> &'static str {
    if ptr == 0 {
        return "";
    }
    // SAFETY: see the function docs.
    unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(ptr as *const u8, len)) }
}

/// The observed shape of one in-flight lock wait.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LockWaitReport {
    /// Stable caller-supplied lock name, e.g. `document.transaction`.
    pub name: &'static str,
    /// Acquisition site: file.
    pub file: &'static str,
    /// Acquisition site: line.
    pub line: u32,
    /// Serial of the registering thread.
    pub thread: u64,
    /// How long it has waited.
    pub waited: Duration,
}

/// One in-flight lock wait; `Drop` returns the slot (RAII so no path can leak a record).
pub struct LockWait {
    slot: usize,
}

impl LockWait {
    /// Registers one lock wait. Call ONLY after `try_lock` has failed: the uncontended hot
    /// path must not pass here (one CAS and one clock read).
    pub fn enter(name: &'static str, file: &'static str, line: u32) -> Self {
        for (index, slot) in SLOTS.iter().enumerate() {
            if slot
                .active
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                continue;
            }
            let (name_ptr, name_len) = split(name);
            let (file_ptr, file_len) = split(file);
            slot.name_ptr.store(name_ptr, Ordering::Release);
            slot.name_len.store(name_len, Ordering::Release);
            slot.file_ptr.store(file_ptr, Ordering::Release);
            slot.file_len.store(file_len, Ordering::Release);
            slot.line.store(line as u64, Ordering::Release);
            slot.thread.store(thread_serial(), Ordering::Release);
            slot.reported.store(false, Ordering::Release);
            slot.started_us
                .store(epoch().elapsed().as_micros() as u64, Ordering::Release);
            return Self { slot: index };
        }
        Self { slot: usize::MAX }
    }
}

impl Drop for LockWait {
    fn drop(&mut self) {
        if self.slot == usize::MAX {
            return;
        }
        SLOTS[self.slot].active.store(false, Ordering::Release);
    }
}

/// Scans the table and returns the first in-flight wait over the threshold (pure read).
pub fn stalled(threshold: Duration) -> Option<LockWaitReport> {
    scan(threshold).next()
}

fn scan(threshold: Duration) -> impl Iterator<Item = LockWaitReport> {
    let now = epoch().elapsed().as_micros() as u64;
    let threshold_us = threshold.as_micros() as u64;
    SLOTS.iter().filter_map(move |slot| {
        if !slot.active.load(Ordering::Acquire) {
            return None;
        }
        let started = slot.started_us.load(Ordering::Acquire);
        let waited_us = now.saturating_sub(started);
        if waited_us < threshold_us {
            return None;
        }
        // SAFETY: the pointer is only written by `split` (a `&'static str`).
        let (name, file) = unsafe {
            (
                join(
                    slot.name_ptr.load(Ordering::Acquire),
                    slot.name_len.load(Ordering::Acquire),
                ),
                join(
                    slot.file_ptr.load(Ordering::Acquire),
                    slot.file_len.load(Ordering::Acquire),
                ),
            )
        };
        Some(LockWaitReport {
            name: if name.is_empty() { "?" } else { name },
            file,
            line: slot.line.load(Ordering::Acquire) as u32,
            thread: slot.thread.load(Ordering::Acquire),
            waited: Duration::from_micros(waited_us),
        })
    })
}

/// Marks a wait as reported.
fn note_reported(report: LockWaitReport) -> bool {
    for slot in SLOTS.iter() {
        if !slot.active.load(Ordering::Acquire) {
            continue;
        }
        let (ptr, len) = split(report.name);
        if slot.name_ptr.load(Ordering::Acquire) == ptr
            && slot.name_len.load(Ordering::Acquire) == len
            && slot.line.load(Ordering::Acquire) == report.line as u64
            && slot.thread.load(Ordering::Acquire) == report.thread
        {
            return !slot.reported.swap(true, Ordering::AcqRel);
        }
    }
    false
}

/// Prints every in-flight wait over the threshold (the whole table, so a cycle is visible).
pub fn dump_if_stalled(threshold: Duration) -> bool {
    let mut dumped = false;
    for report in scan(threshold) {
        if !note_reported(report) {
            continue;
        }
        dumped = true;
        log::error!(
            "[lock] thread={} waiting {} ms at {}:{} for {}",
            report.thread,
            report.waited.as_millis(),
            report.file,
            report.line,
            report.name,
        );
    }
    dumped
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Invariant: a wait that never returns is named, with location and lock name.
    #[test]
    fn a_wait_that_never_returns_is_named() {
        let wait = LockWait::enter("test.mutex", "somewhere.rs", 42);
        std::thread::sleep(Duration::from_millis(30));
        let report = stalled(Duration::from_millis(10)).expect("这次等待必须被判成停滞");
        assert_eq!(report.name, "test.mutex");
        assert_eq!(report.file, "somewhere.rs");
        assert_eq!(report.line, 42);
        assert!(report.waited >= Duration::from_millis(10));
        drop(wait);
        // Other tests' slots may remain, so look it up by name.
        let still = scan(Duration::from_millis(0)).any(|report| report.name == "test.mutex");
        assert!(!still, "归还的等待不得再被点名");
    }

    /// A wait below the threshold is not reported.
    #[test]
    fn a_short_wait_stays_quiet() {
        let _wait = LockWait::enter("test.short", "somewhere.rs", 7);
        let seen = scan(Duration::from_secs(60)).any(|report| report.name == "test.short");
        assert!(!seen, "没到阈值的等待不得被点名");
    }

    /// One wait prints one line.
    #[test]
    fn a_wait_is_reported_once() {
        let _wait = LockWait::enter("test.once", "somewhere.rs", 9);
        std::thread::sleep(Duration::from_millis(20));
        assert!(dump_if_stalled(Duration::from_millis(5)), "第一次必须打印");
        // A second line may come from other tests; only assert this slot is not repeated.
        let mut repeated = false;
        for slot in SLOTS.iter() {
            let (ptr, len) = split("test.once");
            if slot.active.load(Ordering::Acquire)
                && slot.name_ptr.load(Ordering::Acquire) == ptr
                && slot.name_len.load(Ordering::Acquire) == len
            {
                repeated = slot.reported.load(Ordering::Acquire);
            }
        }
        assert!(repeated, "本槽位必须已经记成已报");
    }
}
