// Render cancel token (RenderCancelToken): the cancel signal for one render round.
// Used only by `commands/playback.rs`.
//
// Design notes: docs/backend/src-tauri/commands/render_cancel.md

use std::sync::atomic::Ordering;

use crate::render_scheduler::RENDER_SCHEDULER;

/// Current cancel epoch (read by the scheduler characterization tests).
#[cfg(test)]
pub(crate) fn cancel_epoch() -> u64 {
    RENDER_SCHEDULER.cancel_epoch.load(Ordering::Acquire)
}

/// Serializes every test that touches the process-global render scheduler state (the cancel
/// flag and epoch, the active/restart/pitch flags, the generation and the summary slot).
#[cfg(test)]
pub(crate) static SCHEDULER_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Issues a new global cancel request: sets the flag and advances the epoch.
///
/// Every call site that wants to interrupt the running render must use this function, not
/// `RENDER_SCHEDULER.cancel.store(true, ..)`: a request that does not advance the epoch is ignored by
/// a later round as stale leftover.
pub(crate) fn request_global_cancel() {
    RENDER_SCHEDULER.cancel_epoch.fetch_add(1, Ordering::AcqRel);
    crate::render_scheduler::RENDER_SCHEDULER
        .cancel
        .store(true, Ordering::Release);
}

/// Cancel token for one render round: tracks the raw value of `RENDER_SCHEDULER.cancel`.
/// `playback.rs` builds it and passes `&RenderCancelToken` to `render_single_clip` for
/// checkpoints between its slow stages.
pub(crate) enum RenderCancelToken {
    Background,
}

impl RenderCancelToken {
    /// Token for background pre-render: bound to the global flag so timeline edits can cancel it.
    pub(crate) fn background() -> Self {
        Self::Background
    }

    /// Whether this round has been asked to cancel. `Relaxed` is enough: the flag is only a
    /// soft "exit soon" signal and synchronizes no data.
    pub(crate) fn is_cancelled(&self) -> bool {
        match self {
            Self::Background => crate::render_scheduler::RENDER_SCHEDULER
                .cancel
                .load(Ordering::Relaxed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hifishifter_kernel::sync::MutexExt;
    use std::sync::Mutex;

    /// Tests touching the scheduler cancel flag / epoch must run serially; parallel
    /// tests would interfere through the shared state.
    static GLOBAL_LOCK: &Mutex<()> = &super::SCHEDULER_TEST_LOCK;

    /// Resets the global cancel state and returns the current epoch value.
    fn reset_global_cancel() -> u64 {
        crate::render_scheduler::RENDER_SCHEDULER
            .cancel
            .store(false, Ordering::Release);
        RENDER_SCHEDULER.cancel_epoch.load(Ordering::Acquire)
    }

    /// The token tracks the raw global flag; epoch advance keeps new rounds immune to leftovers.
    #[test]
    fn background_token_tracks_global_flag() {
        let _guard = GLOBAL_LOCK.lock_or_recover();
        reset_global_cancel();

        let token = RenderCancelToken::background();
        assert!(!token.is_cancelled());

        request_global_cancel();
        assert!(token.is_cancelled());

        reset_global_cancel();
    }
}
