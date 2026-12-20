//! ARA-only edit backend: the host provides only ARA 2.0, no native extension.
//!
//! Design notes: docs/backend/hifishifter-plugin/host/ara_only.md

use hifishifter_kernel::editor::host::{EditorHost, HostCapabilities, HostKind};

/// The ARA-only backend: a stateless unit struct (everything comes from the ARA document and
/// the VST3 context, so there is no host handle to go stale).
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct AraOnlyHost;

impl AraOnlyHost {
    pub(crate) const fn new() -> Self {
        Self
    }
}

impl EditorHost for AraOnlyHost {
    fn kind(&self) -> HostKind {
        HostKind::AraOnly
    }

    fn capabilities(&self) -> HostCapabilities {
        HostCapabilities::ara_only()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The single source of "editing is read-only on non-REAPER hosts"; breaking identity or
    /// capabilities would give the frontend write entries that must fail.
    #[test]
    fn the_ara_only_backend_is_an_honest_read_only_peer() {
        let host = AraOnlyHost::new();
        assert_eq!(host.kind(), HostKind::AraOnly);
        let caps = host.capabilities();
        assert!(caps.transport && caps.clip_geometry);
        assert!(!caps.clip_write && !caps.split && !caps.item_clipboard);
        assert!(!caps.undo_stack, "ARA-only 走插件自管的本地栈");
        assert!(host.app_name().is_none() && host.app_version().is_none());
    }
}
