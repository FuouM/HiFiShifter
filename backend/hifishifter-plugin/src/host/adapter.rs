//! Edit-backend selection: use the native extension when the host provides one, else choose by
//! whether ARA is bound (native / ARA-only / capture).
//!
//! Design notes: docs/backend/hifishifter-plugin/host/adapter.md

use hifishifter_kernel::editor::host::{EditorHost, HostCapabilities, HostKind};
use std::sync::Arc;

use super::ara_only::AraOnlyHost;
use super::capture::CaptureHost;
use super::NativeHost;

/// The edit backend currently in effect.
#[derive(Clone)]
pub(crate) enum HostBackend {
    /// The host provides a native edit extension (currently REAPER).
    Native(Arc<NativeHost>),
    /// The host provides only ARA 2.0.
    AraOnly(AraOnlyHost),
    /// No native extension and no ARA binding: material is captured from the input bus.
    Capture(CaptureHost),
}

impl HostBackend {
    /// Selects the backend by "does the host provide a native extension". Falls back to `AraOnly`,
    /// not `Capture`: this runs during `initialize` while the ARA binding window is still open;
    /// the real Capture decision comes from `ExtensionOwner::host_backend` after it closes.
    pub(crate) fn from_native(native: Option<Arc<NativeHost>>) -> Self {
        match native {
            Some(host) => HostBackend::Native(host),
            None => HostBackend::AraOnly(AraOnlyHost::new()),
        }
    }

    pub(crate) fn kind(&self) -> HostKind {
        match self {
            HostBackend::Native(_) => HostKind::Reaper,
            HostBackend::AraOnly(host) => host.kind(),
            HostBackend::Capture(host) => host.kind(),
        }
    }

    pub(crate) fn capabilities(&self) -> HostCapabilities {
        match self {
            HostBackend::Native(host) => host.capabilities(),
            HostBackend::AraOnly(host) => host.capabilities(),
            HostBackend::Capture(host) => host.capabilities(),
        }
    }

    /// Host application name (diagnostics only; **never branch on it**).
    pub(crate) fn app_name(&self) -> Option<&str> {
        match self {
            HostBackend::Native(host) => host.app_name(),
            HostBackend::AraOnly(host) => host.app_name(),
            // Capture does not know the host name; return `None` rather than guess (a guessed name
            // would end up in logs and diagnostics bundles).
            HostBackend::Capture(_) => None,
        }
    }

    pub(crate) fn app_version(&self) -> Option<&str> {
        match self {
            HostBackend::Native(host) => host.app_version(),
            HostBackend::AraOnly(host) => host.app_version(),
            HostBackend::Capture(_) => None,
        }
    }

    /// The underlying native extension adapter; `None` for non-native backends. An escape hatch
    /// for host-specific write-back/split/import paths: check the capability bit before using it.
    pub(crate) fn native(&self) -> Option<&Arc<NativeHost>> {
        match self {
            HostBackend::Native(host) => Some(host),
            HostBackend::AraOnly(_) | HostBackend::Capture(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Without a native extension the choice must be ARA-only, not an "empty backend".
    #[test]
    fn a_host_without_a_native_extension_falls_back_to_ara_only() {
        let backend = HostBackend::from_native(None);
        assert_eq!(backend.kind(), HostKind::AraOnly);
        assert!(backend.native().is_none());
        let caps = backend.capabilities();
        assert!(caps.clip_geometry && !caps.clip_write);
    }

    /// The three backends' capabilities must all differ; copying `ara_only()` for Capture would
    /// make the frontend render a host geometry that does not exist (`clipGeometry: true`).
    #[test]
    fn the_capture_backend_is_distinguishable_from_ara_only() {
        let ara_only = HostBackend::AraOnly(AraOnlyHost::new());
        let capture = HostBackend::Capture(CaptureHost::new());
        assert_ne!(ara_only.kind(), capture.kind());
        assert_ne!(
            ara_only.capabilities(),
            capture.capabilities(),
            "两者唯一的差别是片段几何来源，但这一差别必须在能力位里可见"
        );
        assert!(ara_only.capabilities().clip_geometry);
        assert!(!capture.capabilities().clip_geometry);
        assert!(capture.capabilities().capture);
        assert!(!ara_only.capabilities().capture);
    }
}
