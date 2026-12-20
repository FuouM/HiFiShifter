//! Capture edit backend: the host gave no native extension and this instance is not bound to ARA.
//!
//! Design notes: docs/backend/hifishifter-plugin/host/capture.md

use hifishifter_kernel::editor::host::{EditorHost, HostCapabilities, HostKind};

/// The Capture backend: a stateless unit struct (material lives in
/// `hifishifter_capture::CaptureStore`, position in `ProcessContext`, project rate in
/// `setupProcessing`).
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct CaptureHost;

impl CaptureHost {
    pub(crate) const fn new() -> Self {
        Self
    }
}

impl EditorHost for CaptureHost {
    fn kind(&self) -> HostKind {
        HostKind::Capture
    }

    fn capabilities(&self) -> HostCapabilities {
        HostCapabilities::capture_backend()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The single source of "timeline geometry has no host origin in Capture". `!clip_geometry`
    /// is pinned: copying `ara_only()` would yield `true` and the frontend would read a host
    /// geometry that never exists (an unexplained empty timeline).
    #[test]
    fn the_capture_backend_owns_no_host_clip_geometry() {
        let host = CaptureHost::new();
        assert_eq!(host.kind(), HostKind::Capture);
        let caps = host.capabilities();
        assert!(caps.capture, "这一位就是本后端存在的理由");
        assert!(caps.transport, "工程时间是录制对齐的前提");
        assert!(!caps.clip_geometry, "Capture 宿主不给片段几何");
        assert!(!caps.clip_write && !caps.split && !caps.item_clipboard);
        assert!(!caps.undo_stack, "Capture 走插件自管的本地栈");
        assert!(caps.export_audio && caps.export_data);
        assert!(host.app_name().is_none() && host.app_version().is_none());
    }
}
