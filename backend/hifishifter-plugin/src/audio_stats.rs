//! Cross-format readings of the audio callback: panic count, slow-block metering and the
//! output-fully-written audit switch.
//!
//! Audio thread: atomic reads/writes and one `OnceLock` read only; no allocation, no locks, no
//! file writes (formatting and persisting happen on non-realtime threads).
//!
//! Design notes: docs/backend/hifishifter-plugin/audio_stats.md

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// An audio block longer than this counts as a "slow block" (50 ms, about two 1024-frame blocks
/// at 44.1 kHz; see the design notes).
pub const AUDIO_SLOW_BLOCK: Duration = Duration::from_millis(50);

static AUDIO_PANIC_COUNT: AtomicU64 = AtomicU64::new(0);

static AUDIO_SLOW_BLOCK_COUNT: AtomicU64 = AtomicU64::new(0);

/// Peak slow-block duration in nanoseconds.
static AUDIO_SLOW_BLOCK_PEAK_NS: AtomicU64 = AtomicU64::new(0);

/// Records one caught audio-callback panic (audio thread: one atomic add). A count, not a log:
/// the audio thread must not write files or take the log lock (see
/// `realtime_callbacks_do_not_enter_the_file_logger`); the next UI poll or diagnostic bundle
/// persists it.
pub fn note_panic() {
    AUDIO_PANIC_COUNT.fetch_add(1, Ordering::Relaxed);
}

pub fn panic_count() -> u64 {
    AUDIO_PANIC_COUNT.load(Ordering::Relaxed)
}

/// Blocks rejected in the audio callback (invalid state / concurrent call), counted per reason.
/// Counts, not logs: a host in a bad state calls process every block and a `log::error!` each
/// time would take the file-log lock on the audio thread. Shared by both formats.
static AUDIO_INVALID_STATE_COUNT: AtomicU64 = AtomicU64::new(0);
static AUDIO_CONCURRENT_PROCESS_COUNT: AtomicU64 = AtomicU64::new(0);

pub fn note_invalid_state_rejection() {
    AUDIO_INVALID_STATE_COUNT.fetch_add(1, Ordering::Relaxed);
}

pub fn note_concurrent_process_rejection() {
    AUDIO_CONCURRENT_PROCESS_COUNT.fetch_add(1, Ordering::Relaxed);
}

/// Rejected block counts: `(invalid state, concurrent call)`.
pub fn rejection_stats() -> (u64, u64) {
    (
        AUDIO_INVALID_STATE_COUNT.load(Ordering::Relaxed),
        AUDIO_CONCURRENT_PROCESS_COUNT.load(Ordering::Relaxed),
    )
}

pub fn note_block_elapsed(elapsed: Duration) {
    if elapsed < AUDIO_SLOW_BLOCK {
        return;
    }
    AUDIO_SLOW_BLOCK_COUNT.fetch_add(1, Ordering::Relaxed);
    AUDIO_SLOW_BLOCK_PEAK_NS.fetch_max(
        u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX),
        Ordering::Relaxed,
    );
}

/// Slow-block statistics: `(count, slowest block in ms)`.
pub fn slow_block_stats() -> (u64, u64) {
    (
        AUDIO_SLOW_BLOCK_COUNT.load(Ordering::Relaxed),
        AUDIO_SLOW_BLOCK_PEAK_NS.load(Ordering::Relaxed) / 1_000_000,
    )
}

/// Whether the output-fully-written audit is on (driven by the "high" tier of Help > log
/// verbosity). Shared by both formats because the shared `render_block` writes the planes.
pub fn buffer_audit_enabled() -> bool {
    // Tests need an override: process-wide config cannot be changed in parallel tests. The
    // thread-local affects only the current test thread and resets on Drop.
    #[cfg(any(test, feature = "test-support"))]
    if let Some(value) = test_support::override_value() {
        return value;
    }
    hifishifter_kernel::log_policy::probes_enabled()
}

/// Test-only audit switch override (thread-local; absent from product builds). Gated by the
/// `test-support` feature, not `#[cfg(test)]`, because the format shells' tests need it too
/// (see format_feature_boundary).
#[cfg(any(test, feature = "test-support"))]
pub mod test_support {
    use std::cell::Cell;

    thread_local! {
        static OVERRIDE: Cell<Option<bool>> = const { Cell::new(None) };
    }

    /// Makes the current test thread treat the audit as on; restored on Drop.
    pub struct BufferAuditGuard;

    impl Drop for BufferAuditGuard {
        fn drop(&mut self) {
            OVERRIDE.with(|value| value.set(None));
        }
    }

    pub fn enable_buffer_audit() -> BufferAuditGuard {
        OVERRIDE.with(|value| value.set(Some(true)));
        BufferAuditGuard
    }

    pub fn override_value() -> Option<bool> {
        OVERRIDE.with(Cell::get)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_blocks_over_the_threshold_are_counted() {
        let before = slow_block_stats().0;
        note_block_elapsed(Duration::from_millis(1));
        assert_eq!(slow_block_stats().0, before, "1 ms 的块不是慢块");
        note_block_elapsed(AUDIO_SLOW_BLOCK + Duration::from_millis(10));
        let (count, peak_ms) = slow_block_stats();
        assert!(count > before);
        assert!(peak_ms >= AUDIO_SLOW_BLOCK.as_millis() as u64);
    }

    #[test]
    fn panics_accumulate() {
        let before = panic_count();
        note_panic();
        note_panic();
        assert_eq!(panic_count(), before + 2);
    }

    #[test]
    fn rejections_are_counted_per_reason() {
        let (invalid_before, concurrent_before) = rejection_stats();
        note_invalid_state_rejection();
        note_invalid_state_rejection();
        note_concurrent_process_rejection();
        let (invalid, concurrent) = rejection_stats();
        assert_eq!(invalid, invalid_before + 2);
        assert_eq!(concurrent, concurrent_before + 1);
    }
}
