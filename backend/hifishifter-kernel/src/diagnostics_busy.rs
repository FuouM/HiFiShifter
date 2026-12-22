//! Process-wide "diagnostics running" flag: **while set, the audio path must be silent**.
//!
//! Design notes: docs/backend/hifishifter-kernel/diagnostics_busy.md

use crate::sync::MutexExt;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Number of diagnostics currently running.
static ACTIVE: AtomicUsize = AtomicUsize::new(0);

/// Labels of the running diagnostics (the latest on top); lets a hang dump say which warm-up
/// muted the audio.
static LABELS: std::sync::Mutex<Vec<&'static str>> = std::sync::Mutex::new(Vec::new());

/// Whether a diagnostic is running (**the sole criterion of the real-time path**).
/// Lock-free on purpose: it is called in the audio callback, where any lock can become
/// priority inversion.
pub fn active() -> bool {
    ACTIVE.load(Ordering::Acquire) > 0
}

/// Number of concurrent diagnostics (for diagnostic output).
pub fn depth() -> usize {
    ACTIVE.load(Ordering::Acquire)
}

/// Label of the most recently entered diagnostic; None when none is running.
pub fn busy_label() -> Option<&'static str> {
    LABELS.lock_or_recover().last().copied()
}

/// Lifetime of one diagnostic; decrements on Drop, so early return or `?` cannot leak it.
pub struct BusyGuard {
    label: &'static str,
}

impl BusyGuard {
    /// Enters the diagnostic state; audio stays muted as long as the guard lives.
    pub fn new(label: &'static str) -> Self {
        let depth = ACTIVE.fetch_add(1, Ordering::AcqRel) + 1;
        LABELS.lock_or_recover().push(label);
        log::warn!(
            "[diagnostics] audio muted while '{label}' runs (depth={depth}) — playback continues without sound"
        );
        Self { label }
    }
}

impl Drop for BusyGuard {
    fn drop(&mut self) {
        let depth = ACTIVE.fetch_sub(1, Ordering::AcqRel).saturating_sub(1);
        {
            let mut labels = LABELS.lock_or_recover();
            if let Some(index) = labels
                .iter()
                .rposition(|candidate| *candidate == self.label)
            {
                labels.remove(index);
            }
        }
        log::warn!(
            "[diagnostics] '{}' finished (depth={depth}) — audio output restored",
            self.label
        );
    }
}

/// Enters the diagnostic state (see [`BusyGuard`]).
pub fn enter(label: &'static str) -> BusyGuard {
    BusyGuard::new(label)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both cases share the **process-wide** `ACTIVE` count and must run serially: each
    /// asserts the depth between its own enter and leave, and parallel cases would see each
    /// other's guards (flaky red in full runs).
    static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn serial() -> std::sync::MutexGuard<'static, ()> {
        SERIAL.lock_or_recover()
    }

    /// The count is re-entrant: when two diagnostics overlap, the first to end must not unmute.
    #[test]
    fn overlapping_diagnostics_keep_the_audio_muted_until_the_last_one_ends() {
        let _serial = serial();
        assert!(!active());
        let first = enter("prewarm");
        assert!(active());
        let second = enter("benchmark");
        assert_eq!(depth(), 2);
        drop(first);
        assert!(active(), "第二个诊断还在跑，静音不能解除");
        drop(second);
        assert!(!active());
        assert_eq!(depth(), 0);
    }

    /// A guard dropped by `?` or early return decrements too (guaranteed by Drop).
    #[test]
    fn a_dropped_guard_always_releases() {
        let _serial = serial();
        {
            let _guard = enter("scoped");
            assert!(active());
        }
        assert!(!active());
    }
}
