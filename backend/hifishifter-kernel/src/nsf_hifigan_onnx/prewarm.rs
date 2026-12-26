//! Background prewarm, availability queries and ONNX diagnostic info.
//!
//! Design notes: docs/backend/hifishifter-kernel/nsf_hifigan_onnx/prewarm.md

use super::model_paths::resolve_model_paths;
use super::session::{active_ep, get_or_init_shared_session};
use crate::ort::init::ensure_ort_init_logged;
use crate::ort::prewarm::PrewarmState;
use std::sync::OnceLock;

pub(super) static PREWARM: PrewarmState = PrewarmState::new();

/// Starts a background session prewarm idempotently; never blocks the caller. Called explicitly
/// by app startup; `is_available()` only reads the result. A build can take seconds (DirectML
/// first inference 1.5 s+), so it must never run on the UI thread / frontend init commands /
/// engine worker / snapshot building.
pub fn ensure_background_prewarm() {
    if !PREWARM.try_start() {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("ort-prewarm-nsf-hifigan".to_string())
        .spawn(|| {
            // Prewarm must be silent too: it builds a session and runs the first-inference smoke
            // test (a benchmark-like load) automatically at startup.
            let _busy = crate::diagnostics_busy::enter("prewarm-nsf-hifigan");
            let _budget = crate::vocoder_ort_session::DiagnosticBudget::enter(2);
            let res = get_or_init_shared_session().map(|_| ());
            // Not getting the lease is no verdict (see `prewarm_verdict`): a diagnostic run holds
            // the build lease throughout, so prewarm can time out on it; that does not mean the
            // model is broken and must not be cached as "unavailable".
            PREWARM.finish(crate::vocoder_ort_session::prewarm_verdict(res));
        });
}

/// Whether the model files are on disk (not whether a session can be built). Hits are cached
/// (a final state), misses are re-probed so a user can add the model dir without restarting
/// (see docs page).
fn model_files_present() -> bool {
    static PRESENT: OnceLock<()> = OnceLock::new();
    if PRESENT.get().is_some() {
        return true;
    }
    if resolve_model_paths().is_ok() {
        let _ = PRESENT.set(());
        return true;
    }
    false
}

/// Non-blocking availability query: never builds a session. Optimistic (true) until prewarm has
/// finished, because on false callers skip processor rendering or separation/analysis; real
/// failures surface on first use and are cached as false. Exception: no optimism when the
/// weights are not on disk, see [`model_files_present`].
pub fn is_available() -> bool {
    // Availability is read-only: snapshot/parameter queries must not start ORT threads quietly.
    // The App prewarms explicitly after registering models; the plugin worker loads via
    // get_or_init, avoiding a thread racing process/DLL exit when a short query ends.
    match PREWARM.confirmed_unavailable() {
        Some(e) => {
            let debug = crate::log_policy::probes_enabled();
            if debug && PREWARM.first_unavailable_report() {
                log::warn!("nsf_hifigan_onnx: unavailable: {e}");
            }
            false
        }
        None => {
            if model_files_present() {
                return true;
            }
            if PREWARM.first_unavailable_report() {
                log::error!(
                    "nsf_hifigan_onnx: unavailable: model weights are not on disk ({})",
                    resolve_model_paths().err().unwrap_or_default()
                );
            }
            false
        }
    }
}

// Helper functions for diagnostics
pub fn compiled() -> bool {
    true
}

pub fn model_load_error() -> Option<String> {
    PREWARM.confirmed_unavailable()
}

pub fn ep_choice() -> String {
    crate::env_config::ort_ep_raw()
        .unwrap_or_else(|| "auto".to_string())
        .trim()
        .to_ascii_lowercase()
}

// Task 1.9: ONNX diagnostic info
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OnnxDiagnosticInfo {
    pub compiled: bool,
    pub available: bool,
    pub error: Option<String>,
    pub ep_choice: String,
    pub active_ep: String,
    pub onnx_version: Option<String>,
    pub providers: Option<Vec<String>>,
    /// Full GPU diagnostic info (available providers, smoke test, etc.)
    pub gpu_diagnostic: Option<crate::vocoder_ort_session::GpuDiagnostic>,
}

pub fn diagnose_onnx_availability() -> OnnxDiagnosticInfo {
    let compiled = compiled();
    let ep_choice_val = ep_choice();

    if !compiled {
        return OnnxDiagnosticInfo {
            compiled: false,
            available: false,
            error: Some("ONNX feature not compiled".to_string()),
            ep_choice: "disabled".to_string(),
            active_ep: "none".to_string(),
            onnx_version: None,
            providers: None,
            gpu_diagnostic: None,
        };
    }

    let available = is_available();
    let error = if !available { model_load_error() } else { None };

    // Gather provider info
    let providers = if ensure_ort_init_logged().is_ok() {
        Some(crate::vocoder_ort_session::diagnose_available_providers())
    } else {
        None
    };

    let onnx_version = Some(format!("ort {}", env!("CARGO_PKG_VERSION")));

    // Gather GPU diagnostic
    let gpu_diagnostic = if ensure_ort_init_logged().is_ok() {
        Some(crate::vocoder_ort_session::diagnose_gpu())
    } else {
        None
    };

    OnnxDiagnosticInfo {
        compiled,
        available,
        error,
        ep_choice: ep_choice_val,
        active_ep: active_ep(),
        onnx_version,
        providers,
        gpu_diagnostic,
    }
}
