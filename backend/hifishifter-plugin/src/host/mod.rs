//! Thin adapter for host-specific extensions; audio authority stays ARA (no RPP or script reads
//! posing as host sources).
pub(crate) mod adapter;
pub(crate) mod ara_only;
pub(crate) mod capture;
/// The **single** projection of host facts onto clips (invariant I-1).
pub(crate) mod facts;
pub(crate) mod geometry;
pub(crate) mod history;
/// Host thread marshalling (bounded wait): commands run on plugin threads while host APIs accept
/// only the host's own model/UI thread.
pub(crate) mod marshal;
/// Host MIDI command surface (one target table, two adapters).
pub(crate) mod midi_service;
/// The single conversion between clip id and host MIDI target.
pub(crate) mod midi_target_registry;
pub(crate) mod midi_workspace;
pub(crate) mod reaper;
/// Reentrancy guard and watchdog for host calls: makes "this thread is inside a host call" a
/// readable fact; ARA callbacks use it to decide whether they may wait.
pub(crate) mod reentrancy;
/// Sampling stall watchdog: names "a host call that never returns". Separate from `reentrancy`
/// (which answers "am I inside a host call"; this answers "how long has it not returned").
pub(crate) mod stall_watch;
/// Host thread role marker: makes "this thread must not take GUI locks" decidable.
pub(crate) mod thread_mark;

// Neutral facade: generic layers (`editor/`, `render/`) reach the host native layer only through
// here and never name `reaper`; REAPER-specific APIs/type strings/keys stay inside `reaper/`.
pub(crate) use midi_service::HostMidiService;
pub(crate) use midi_workspace::HostMidiTarget;
#[cfg(any(test, feature = "test-support"))]
pub use reaper::MockHost;
pub(crate) use reaper::{
    clipboard, host_edit, host_split, undo, HostClipTarget, HostTrackTarget, NativeHost, UiItem,
    UiTake, UiTrack,
};
pub(crate) use reentrancy::{in_host_call, on_host_thread, AraCallbackGuard, HostCallGuard};
/// Records which phase this thread's current host call has reached (see `stall_watch`).
pub(crate) use stall_watch::mark as mark_progress;
pub(crate) use thread_mark::{
    host_thread_may_not_lock, host_thread_role, HostThreadRole, LongLock, RoleGuard,
};
pub(crate) mod work_budget;
