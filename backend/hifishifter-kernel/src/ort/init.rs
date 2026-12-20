//! One-time ONNX Runtime environment setup shared by every ONNX model module.
//!
//! Design notes: docs/backend/hifishifter-kernel/ort.md

use std::sync::{Once, OnceLock};

static ORT_INIT: OnceLock<Result<(), String>> = OnceLock::new();

/// Registers the alternative ORT backend used on Intel macOS (`ort-sys` ships no x86_64-apple
/// binary, so `ort-tract` supplies the API). `ort::api()` panics until `ort::set_api` installs one;
/// `set_api` is a process-global one-shot, so calling it at every ORT entry point is harmless and
/// the `Once` avoids rebuilding the function table.
pub(crate) fn ensure_ort_backend() {
    register_alternative_backend();
}

#[cfg(any(
    all(target_os = "macos", target_arch = "x86_64"),
    all(target_os = "android", target_arch = "x86_64")
))]
fn register_alternative_backend() {
    static BACKEND: std::sync::Once = std::sync::Once::new();
    BACKEND.call_once(|| {
        ort::set_api(ort_tract::api());
        log::info!(
            "[ort] registered the ort-tract CPU backend (no native ORT binary for this target)"
        );
    });
}

/// On every other target `ort` links the native ONNX Runtime directly, so
/// there is no alternative API to install.
#[cfg(not(any(
    all(target_os = "macos", target_arch = "x86_64"),
    all(target_os = "android", target_arch = "x86_64")
)))]
fn register_alternative_backend() {}

/// Creates the global ORT environment once. `commit()` returns false when another module already
/// committed the environment; the active one stays valid, and `Environment::current()` below makes
/// sure the OrtEnv really exists.
pub(crate) fn ensure_ort_init() -> Result<(), String> {
    ensure_ort_backend();
    match ORT_INIT.get_or_init(|| {
        ort::init().with_name("hifishifter").commit();

        if let Err(e) = ort::environment::Environment::current() {
            return Err(format!("failed to create ORT environment: {e}"));
        }
        Ok(())
    }) {
        Ok(()) => Ok(()),
        Err(e) => Err(e.clone()),
    }
}

/// [`ensure_ort_init`] plus a one-time log of the ORT build and the available providers (the
/// NSF-HiFiGAN entry; the provider probe is not wanted on the FCPE / HNSEP paths).
pub(crate) fn ensure_ort_init_logged() -> Result<(), String> {
    ensure_ort_init()?;
    static PROVIDERS_LOGGED: Once = Once::new();
    PROVIDERS_LOGGED.call_once(|| {
        log::warn!("[ort] initialized: {}", ort::info());
        let providers = crate::vocoder_ort_session::diagnose_available_providers();
        log::warn!("[ort] available providers: {providers:?}");
    });
    Ok(())
}
