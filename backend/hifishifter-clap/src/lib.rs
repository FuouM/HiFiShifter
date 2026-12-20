//! CLAP plugin shell of HiFiShifter: ABI translation only, no VST3 SDK or app runtime.
//!
//! Design notes: docs/backend/hifishifter-clap/lib.md

// ABI structs mirror the C headers field by field; field semantics live in the CLAP headers.
#![allow(missing_docs)]
#![allow(clippy::items_after_test_module, clippy::new_without_default)]
pub mod abi;
pub mod ara;
pub mod audio;
pub mod entry;
pub mod gui;
pub mod latency_tail;
pub mod log_host;
pub mod ports;
pub mod process;
pub mod render_ext;
pub mod state;
pub mod timer;

/// Disables the async session preheat before `main` so process exit cannot tear it down
/// mid-build (see the docs page).
#[cfg(test)]
mod test_prewarm_guard {
    #[ctor::ctor(unsafe)]
    fn disarm_async_session_prewarm() {
        hifishifter_kernel::vocoder_ort_session::set_async_session_prewarm(false);
    }
}

pub use entry::{instance, instance_mut, Instance};

/// Build identity read by the black-box probe (CLAP 1.1.9 / product version / target).
pub fn build_identity() -> String {
    format!(
        "HiFiShifter {} clap-1.1.9 {}-{}",
        entry::VERSION,
        std::env::consts::OS,
        std::env::consts::ARCH
    )
}
