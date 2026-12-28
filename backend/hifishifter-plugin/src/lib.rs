//! Format-independent implementation layer of the HiFiShifter plugin (rlib shared by the
//! VST3 and CLAP shells).
//!
//! Design notes: docs/backend/hifishifter-plugin/lib.md

// Clippy policy: the accepted style lints below are explained in the design notes.
#![allow(
    // Playback snapshots are boxed one by one: `AtomicPtr` points into the box, and a `Vec`
    // would move elements on growth and invalidate published raw pointers.
    clippy::vec_box,
    // Test modules sit next to the code under test; reordering would be a pure move diff.
    clippy::items_after_test_module,
    // Test wait loops poll `while <invariant>`; the deadline assertion in the body times out.
    clippy::while_immutable_condition,
    // Shell-shared types must be `pub` while their signatures expose internal collaborators.
    private_interfaces,
)]

pub mod ara;
pub mod audio_abi;

pub use audio_abi::BufferError;
pub mod audio_block;
pub mod audio_stats;
pub mod block_context;
mod capture;
/// The **only** file logger, shared by both formats; shells call `init()` at their entry.
pub mod diagnostics;
pub mod editor;
#[allow(missing_docs)]
pub mod fade;
#[allow(missing_docs)]
pub mod host_identity;
pub mod mcp;
pub mod render;
pub mod runtime;
mod settings_store;
pub mod startup;
pub mod state_channel;
mod state_codec;
/// Test only: strip the host-visible component state bytes down to the `EditState` JSON.
/// Exported from the crate root so shell tests share the one unwrapping implementation.
#[cfg(any(test, feature = "test-support"))]
pub use state_codec::decode_component_state_json;
pub mod state_stream;
#[cfg(any(test, feature = "test-support"))]
mod test_allocator;
#[cfg(any(test, feature = "test-support"))]
mod test_host;
/// VST3 ABI vocabulary (see the module docs for why it may live in the shared layer).
pub mod vst3_abi;

/// The **only** public exit of the shared test fixtures (`test-support` feature; absent from
/// product builds, pinned by `format_feature_boundary`).
#[cfg(any(test, feature = "test-support"))]
pub mod test_support {
    mod fixtures;

    pub use crate::host::MockHost;
    pub use crate::test_allocator::{begin, end};
    pub use crate::test_host::{
        assert_address, exclusive_assert_registry, shared_assert_registry, HostFixture,
    };
    pub use fixtures::{fixture, workspace_fixture};

    /// Register a test identity in the process-level region registry (shell-side wrapper of
    /// `region_owners().register`; the registry types stay private).
    pub fn register_region_owner(key: u64, document: u64, slot: usize) -> Result<(), String> {
        use hifishifter_plugin_core::sync::MutexExt;
        crate::render::ownership::region_owners()
            .lock_or_recover()
            .register(key, document, slot)
            .map_err(|error| format!("{error:?}"))
    }
}

/// Turns off the async warm-up before `main` in test binaries (otherwise libtest's exit can
/// crash mid-session-build); see `settings_store::apply_to_process`. Runs via `ctor`, so it
/// covers all chunks.
#[cfg(test)]
mod test_prewarm_guard {
    #[ctor::ctor(unsafe)]
    fn disarm_async_session_prewarm() {
        hifishifter_kernel::vocoder_ort_session::set_async_session_prewarm(false);
    }
}
pub(crate) mod host;
/// Version for display. Single source is `src-tauri/tauri.conf.json`, injected by `build.rs`
/// as `HFS_PRODUCT_VERSION`; do not use `CARGO_PKG_VERSION`.
pub(crate) const VERSION: &str = env!("HFS_PRODUCT_VERSION");

/// Form label for the About dialog and diagnostics bundle: capture path (a capture store and
/// no ARA binding) or ARA path. Never hard-code "ARA plugin".
pub(crate) fn plugin_form_label(
    owner: Option<&crate::render::extension::ExtensionOwner>,
) -> &'static str {
    // Chosen by tag and matched explicitly so a new format forces a decision here.
    let capture = owner.is_some_and(|owner| !owner.is_ara_bound());
    match (log_tag(), capture) {
        ("clap", true) => "CLAP plug-in (capture)",
        ("clap", false) => "CLAP / ARA plug-in",
        ("vst3", true) => "VST3 plug-in (capture)",
        ("vst3", false) => "VST3 / ARA plug-in",
        (other, _) => {
            log::warn!(
                "[plugin] unknown log tag {other:?}; the about/diagnostic label falls back to generic wording"
            );
            if capture {
                "plug-in (capture)"
            } else {
                "plug-in"
            }
        }
    }
}

/// Plugin type tag of this cdylib (`vst3` / `clap` / a future `au`): the single registration
/// point of the format identity; log prefix, form label, file name and session header derive
/// from it. A new format only calls `set_log_tag("<tag>")` once at its entry.
static LOG_TAG: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();

/// Register the plugin type tag; duplicates are ignored (the first wins). Call it from the
/// earliest cdylib entry, before any logging.
pub fn set_log_tag(tag: &'static str) {
    let _ = LOG_TAG.set(tag);
}

/// Current plugin type tag; VST3 when none was registered (historical default).
pub fn log_tag() -> &'static str {
    LOG_TAG.get().copied().unwrap_or("vst3")
}

pub fn log_product() -> String {
    format!("HiFiShifter {} plug-in", log_tag().to_ascii_uppercase())
}

/// Resolve and record the host identity (process evidence chain, shared by both formats).
/// CLAP must call it too, or its log file stays `plugin-clap-unknown.log`.
pub fn resolve_host_identity() {
    crate::host_identity::resolve_and_record_host_identity();
}

/// Process-level initialisation shared by both formats: product version plus the one-shot
/// user directory layout migration (once per host process, run by the plugin because users
/// may never open the standalone app).
///
/// Must run before `diagnostics::init()`: creating the log directory first would stop the
/// migration from moving old logs (it never merges when both roots exist).
pub fn initialize_process_state() {
    // Register the hook before migrating so every entry does not repeat this ordering.
    hifishifter_plugin_core::set_layout_migration_hook(|| {
        hifishifter_kernel::app_paths_migrate::ensure_layout_v2().log_summary("plugin");
    });
    hifishifter_plugin_core::set_product_version(crate::VERSION);
    // Feeds the `[lock]` readings the thread role: see `plugin_core::sync::set_lock_thread_role`.
    hifishifter_plugin_core::set_lock_thread_role(|| {
        crate::host::host_thread_role().map(|role| role.as_str())
    });
    hifishifter_plugin_core::ensure_layout_v2_once();
}

/// Register the inference model and vocoder resources (shared by both formats). Idempotent,
/// so both module entries call it early.
pub fn initialize_resources() {
    crate::editor::resources::initialize_models();
    crate::editor::resources::log_frontend_directory_once();
}

/// Write one diagnostic line (through `log`, not `println!`). Shells use it too, so the
/// `[<tag>]` prefix always comes from [`log_tag`].
pub fn log_line(message: &str) {
    log::info!("[{}] {message}", log_tag());
}

/// Enter an ARA/VST3 callback called directly by the host and count its time into the
/// `[ara] callback total` ledger. Returns `impl Drop` so the internal guard type stays hidden.
pub fn ara_callback_scope(name: &'static str) -> impl Drop {
    host::AraCallbackGuard::enter(name)
}

/// GUI lifecycle diagnostic line: a session boundary, mid tier (Info).
pub fn gui_log_line(message: &str) {
    log::info!("[gui] {message}");
}

/// The "module loaded" diagnostic line at the module entry (both formats): tells a mere scan
/// from real use, with version and target platform.
pub fn log_module_loaded() {
    gui_log_line(&format!(
        "module loaded: {} ({} {})",
        crate::VERSION,
        std::env::consts::OS,
        std::env::consts::ARCH
    ));
}

/// Panic containment for FFI entries: a panic crossing an `extern "system"` boundary aborts
/// the host. **Every host-called entry** must use it. The caller supplies the honest failure
/// value (`fallback`); contained panics are logged with their payload.
pub(crate) fn guard_ffi<R>(fallback: R, f: impl FnOnce() -> R) -> R {
    hifishifter_plugin_core::guard_ffi(fallback, f)
}

/// The **only** module unload implementation, called by both formats' module entries.
/// Tears down the editor and waits for slow-lane tasks (which hold this module's code);
/// log buffers are flushed by the caller afterwards. Returns whether all editors closed.
pub fn shutdown_module() -> bool {
    // Stop the process-wide MCP Hub, close the GUI (it writes diagnostic lines), then wait
    // for the slow lane.
    crate::guard_ffi(false, || {
        // 插件 MCP Hub 是进程级单例，不归任何一个编辑器所有；模块卸载时
        // 必须同步停掉它并删除发现租约，否则宿主仍在运行时 MCP 服务线程会
        // 继续执行本模块的代码，stdio 桥也会继续指向一个已卸载的插件。
        if !crate::mcp::hub::shutdown_for_module_unload(std::time::Duration::from_secs(2)) {
            crate::gui_log_line("module shutdown: MCP Hub thread did not stop in time");
        }
        let editors = editor::shutdown();
        // Time-limited: slow-lane tasks take minutes. The module is pinned by
        // `editor::pin_module`, so a later FreeLibrary does not really unload it.
        let lane_idle = editor::slow_lane::wait_until_idle(std::time::Duration::from_secs(2));
        if !lane_idle {
            crate::gui_log_line(
                "module shutdown: slow lane still busy; the module stays resident until it finishes",
            );
        }
        editors
    })
}
