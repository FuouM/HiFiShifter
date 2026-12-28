//! Format-agnostic contract of the HiFiShifter plugin.
//!
//! Design notes: docs/backend/hifishifter-plugin-core/lib.md
//!
//! Boundary: no plugin-format ABI types and no companion SDK; shells convert once.

#![deny(missing_docs)]
#![allow(
    // The test module sits next to the code under test.
    clippy::items_after_test_module,
    clippy::vec_box,
    clippy::while_immutable_condition,
)]

#[allow(missing_docs)]
pub mod budget;
#[allow(missing_docs)]
pub mod component_state;
pub mod local_data;
pub mod lock_watch;
#[allow(missing_docs)]
pub mod plugin_log_name;
pub mod resource_root;
#[allow(missing_docs)]
pub mod sync;

use std::path::Path;
use std::sync::OnceLock;

/// Product display name; MUST match every format descriptor and the ARA plugInName.
pub const CLASS_NAME: &str = "HiFiShifter";

/// Name of the main audio bus (shared by both formats).
pub const MAIN_BUS_NAME: &str = "Main";
/// ARA factory ID (immutable after release).
pub const FACTORY_ID: &str = "com.hifishifter.ara";
/// ARA archive ID (immutable after release).
pub const ARCHIVE_ID: &str = "com.hifishifter.ara.archive";

/// Process-wide product version, registered once by each cdylib at module entry.
static PRODUCT_VERSION: OnceLock<&'static str> = OnceLock::new();

/// Registers the product version (MUST be called at every cdylib's module entry).
pub fn set_product_version(version: &'static str) {
    let _ = PRODUCT_VERSION.set(version);
}

/// Product version; empty when unregistered.
pub fn product_version() -> &'static str {
    PRODUCT_VERSION.get().copied().unwrap_or("")
}

/// Registers the host-thread probe (see [`sync::set_lock_thread_role`]).
pub fn set_lock_thread_role(probe: fn() -> Option<&'static str>) {
    sync::set_lock_thread_role(probe);
}

/// Panic containment for FFI entry points: a panic becomes `fallback`.
pub fn guard_ffi<R>(fallback: R, f: impl FnOnce() -> R) -> R {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(value) => value,
        Err(payload) => {
            let message = payload
                .downcast_ref::<&str>()
                .map(|s| (*s).to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "unknown panic payload".to_string());
            log::error!("[ffi-guard] panic contained at FFI boundary: {message}");
            fallback
        }
    }
}

/// Storage layout migration hook (injected so core does not depend on the kernel).
static LAYOUT_MIGRATION: OnceLock<fn()> = OnceLock::new();

/// Registers the one-off user-directory layout migration.
pub fn set_layout_migration_hook(hook: fn()) {
    let _ = LAYOUT_MIGRATION.set(hook);
}

/// Runs the layout migration (once per host process).
pub fn ensure_layout_v2_once() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        if let Some(hook) = LAYOUT_MIGRATION.get() {
            hook();
        } else {
            log::warn!("[plugin] storage layout migration hook is not registered");
        }
    });
}

/// Whether a **frontend directory** has its entry (`<dir>/plugin.html`; packaging self-check). For
/// a resource root use `resource_root::resource_root_has_frontend`.
pub fn has_frontend_entry(dir: &Path) -> bool {
    dir.join("plugin.html").is_file()
}
