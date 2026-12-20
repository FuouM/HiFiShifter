//! The **target table** of the host MIDI command surface.
//!
//! Design notes: docs/backend/hifishifter-plugin/host/midi_service.md

use super::midi_target_registry::{resolve, MidiTargetError};
use super::midi_workspace::{HostMidiTarget, HostMidiWorkspace};
use super::reaper::{HostTrackTarget, NativeHost};
use hifishifter_plugin_core::sync::MutexExt;
use std::sync::{Arc, Mutex};

/// The **single** entry to host MIDI. Holds one target table ([`HostMidiWorkspace`]); how the
/// table is obtained is decided by the caller (see `EditorSession::refresh_host_midi_workspace`),
/// because refreshing needs the owner (authorization closure, closed state).
#[derive(Default)]
pub(crate) struct HostMidiService {
    workspace: Mutex<HostMidiWorkspace>,
}

impl HostMidiService {
    /// Refreshes the target table. Reads only `NativeHost::ui_scope` and **needs no document**
    /// (plain inserts have no DocumentSession).
    pub(crate) fn refresh(
        &self,
        host: &Arc<NativeHost>,
        authorized: &impl Fn() -> bool,
        adopted: &[String],
    ) -> Result<(), String> {
        self.workspace
            .lock_or_recover()
            .refresh(host, authorized, adopted)
    }

    /// Lends the whole table for one read-only projection (presentation layer). A closure, not a
    /// returned reference: the lock stays inside the service, since a caller that writes the
    /// timeline and re-takes the lock would self-deadlock.
    pub(crate) fn with_workspace<T>(&self, read: impl FnOnce(&HostMidiWorkspace) -> T) -> T {
        let workspace = self.workspace.lock_or_recover();
        read(&workspace)
    }

    /// Gets a target by clip id; `target_not_found` when absent.
    pub(crate) fn target(&self, clip_id: &str) -> Result<HostMidiTarget, MidiTargetError> {
        let workspace = self.workspace.lock_or_recover();
        resolve(workspace.targets_map(), clip_id).cloned()
    }

    /// As above, but "absent" is `None` (for "should this one be shown" decisions).
    pub(crate) fn find(&self, clip_id: &str) -> Option<HostMidiTarget> {
        self.target(clip_id).ok()
    }

    /// Track write target in the workspace (for creating items).
    pub(crate) fn track_target(&self, bare_track_id: &str) -> Option<HostTrackTarget> {
        self.workspace.lock_or_recover().track_target(bare_track_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::reaper::MockHost;

    /// A fresh service is empty: no inventory, no target, and "none" must be queryable.
    #[test]
    fn a_fresh_service_has_no_targets() {
        let service = HostMidiService::default();
        assert_eq!(
            service.with_workspace(|workspace| workspace.targets().count()),
            0
        );
        assert!(service.find("host-item-{A}").is_none());
        assert!(service.track_target("track-1").is_none());
    }

    /// Unknown clip id: resolution returns `target_not_found` **before touching the host**.
    #[test]
    fn an_unknown_clip_id_never_reaches_the_host() {
        let service = HostMidiService::default();
        let error = service
            .target("hfs-ui-1-2-host-item-{B}")
            .err()
            .expect("unknown clip id must fail");
        assert_eq!(error.code(), "target_not_found");
    }

    /// Refreshing a fake-host inventory without a MIDI API gives an **empty** workspace, not an
    /// error.
    #[test]
    fn refreshing_without_a_midi_api_yields_an_empty_workspace() {
        let fixture = MockHost::new();
        fixture.enable_writer();
        fixture.enable_media();
        fixture.inventory_enabled.set(true);
        let host = Arc::new(fixture.client());
        let service = HostMidiService::default();
        service.refresh(&host, &|| true, &[]).expect("refresh");
        assert_eq!(
            service.with_workspace(|workspace| workspace.targets().count()),
            0
        );
        service
            .refresh(&host, &|| true, &[])
            .expect("refresh twice");
        assert_eq!(
            service.with_workspace(|workspace| workspace.targets().count()),
            0
        );
    }
}
