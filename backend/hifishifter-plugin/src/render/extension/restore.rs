//! Progress bookkeeping for persisted-state restore: `RESTORE_*` readings and
//! `RestoreProgress`.
//!
//! Design notes: docs/backend/hifishifter-plugin/render/extension/restore.md

/// Persisted state was never attempted.
pub(crate) const RESTORE_NEVER: u8 = 0;
/// Persisted state merged successfully.
pub(crate) const RESTORE_APPLIED: u8 = 1;
/// Persisted state arrived but the document is not ready / still retrying (not a fault).
pub(crate) const RESTORE_PENDING: u8 = 2;
/// Persisted state failed to merge and no retry path remains (a real fault).
pub(crate) const RESTORE_FAILED: u8 = 3;
/// Upper bound of host-graph inactivity; beyond it the UI reports "not received" and the
/// restore switches to slow retries. Measured from the last graph-signature change.
pub(crate) const RESTORE_WAIT_WINDOW: std::time::Duration = std::time::Duration::from_secs(10);
/// Retry interval after "not received" was reported; the payload is kept.
pub(crate) const RESTORE_RETRY_INTERVAL: std::time::Duration = std::time::Duration::from_secs(10);

/// Wait bookkeeping for one restore payload, advanced only by host-graph changes.
/// The fields are read and written together.
#[derive(Default)]
pub(super) struct RestoreProgress {
    /// Instant of the last graph-signature change (`None` = no payload yet).
    pub(super) since: Option<std::time::Instant>,
    /// Graph signature seen last time.
    pub(super) signature: u64,
    /// Whether this wait already reported "not received" (avoids re-reporting every poll).
    pub(super) reported: bool,
}
