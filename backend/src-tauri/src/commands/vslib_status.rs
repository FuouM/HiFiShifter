//! vslib availability query, same shape as `onnx_status`: tells the frontend whether this
//! backend is usable in the current build so the algorithm list filters by capability.
//!
//! vslib is link-time (import library, `#[link]` in `hifishifter-kernel/src/vslib.rs`); it is
//! unavailable when the feature is off / not Windows x86_64, or `VslibGetVersion` probing fails.

use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VslibStatusPayload {
    /// Whether vslib is compiled into this build.
    pub compiled: bool,
    /// Whether usable (compiled and probe succeeded).
    pub available: bool,
    /// Library version (when the probe succeeded).
    pub version: Option<i32>,
    /// Reason it is unavailable; null when available.
    pub error: Option<String>,
}

pub(super) fn get_vslib_status() -> VslibStatusPayload {
    // The cfg must match `mod vslib` in `lib.rs` exactly, including `target_arch`: `build.rs`
    // links `vslib_x64` only on x86_64-Windows while `#[link]` is unconditional, so on Windows
    // ARM64 compiling it in gives a link failure, not "unavailable".
    #[cfg(all(feature = "vslib", target_os = "windows", target_arch = "x86_64"))]
    {
        let version = hifishifter_kernel::vslib::probe();
        VslibStatusPayload {
            compiled: true,
            available: version.is_some(),
            version,
            error: if version.is_some() {
                None
            } else {
                Some("vslib: VslibGetVersion 未返回有效版本号".to_string())
            },
        }
    }

    #[cfg(not(all(feature = "vslib", target_os = "windows", target_arch = "x86_64")))]
    {
        let reason = if cfg!(feature = "vslib") {
            "vslib: 仅在 Windows x86_64 上可用"
        } else {
            "vslib: 未启用 vslib feature"
        };
        VslibStatusPayload {
            compiled: false,
            available: false,
            version: None,
            error: Some(reason.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    /// A build without the vslib feature (or not Windows x86_64) must report unavailable with a
    /// reason; the frontend uses it to filter vslib out of the algorithm list.
    #[test]
    #[cfg(not(all(feature = "vslib", target_os = "windows", target_arch = "x86_64")))]
    fn unavailable_without_vslib() {
        use super::get_vslib_status;
        let status = get_vslib_status();
        assert!(!status.compiled);
        assert!(!status.available);
        assert!(status.version.is_none());
        assert!(status.error.is_some());
    }
}
