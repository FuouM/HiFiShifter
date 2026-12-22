//! EP registry: process-wide disable latches, runtime EP / DirectML device overrides and the EP
//! choice per model role.
//!
//! Design notes: docs/backend/hifishifter-kernel/vocoder_ort_session/ep_registry.md

use super::OrtSessionRole;
use crate::sync::MutexExt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

/// Set once a CoreML smoke test times out or fails hard.  The CoreML EP is
/// then skipped for the rest of the process (WebGPU/CPU take over) so a
/// hung CoreML inference can never block the benchmark or rendering again.
static COREML_DISABLED: OnceLock<std::sync::atomic::AtomicBool> = OnceLock::new();

/// Set once a WebGPU inference (smoke test or real run) times out.  The
/// WebGPU EP is then skipped for the rest of the process (CPU takes over),
/// mirroring the CoreML latch.  Without it, a timed-out Dawn/Vulkan hang
/// would be retried with a *fresh* WebGPU session after every timeout —
/// each retry costing the full 120 s again (see the vocoder's
/// `disable_hung_ep_and_rebuild`).
static WEBGPU_DISABLED: OnceLock<std::sync::atomic::AtomicBool> = OnceLock::new();

/// Reader is only referenced by the WebGPU-capable session-build branches
/// (Linux x86_64 / macOS ARM64); gate it like `coreml_disabled` so Windows
/// builds don't see a dead function.
#[cfg(any(
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
pub(super) fn webgpu_disabled() -> bool {
    WEBGPU_DISABLED
        .get_or_init(|| std::sync::atomic::AtomicBool::new(false))
        .load(std::sync::atomic::Ordering::Relaxed)
}

pub fn disable_webgpu(reason: &str) {
    log::warn!("ort_session: disabling WebGPU EP for this process: {reason}");
    WEBGPU_DISABLED
        .get_or_init(|| std::sync::atomic::AtomicBool::new(false))
        .store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Bookkeeping of "bad" DirectML devices, per device and not per process (an integrated GPU
/// timeout must not disable the discrete GPU; see the docs page). `devices`: adapter indices
/// known to hang / time out; `all`: whole-process disable when the device cannot be determined
/// (DXGI enumeration failed, DML2 auto selection).
#[cfg(target_os = "windows")]
#[derive(Debug, Default)]
pub(super) struct DmlDisableState {
    all: bool,
    devices: std::collections::BTreeSet<i32>,
}

#[cfg(target_os = "windows")]
impl DmlDisableState {
    /// Whether the device is marked unusable (`None` = unknown: only the global disable counts).
    pub(super) fn is_disabled(&self, device: Option<i32>) -> bool {
        self.all || device.is_some_and(|d| self.devices.contains(&d))
    }

    /// Records a failure; returns whether it was usable before (log only on a real flip).
    pub(super) fn disable(&mut self, device: Option<i32>) -> bool {
        match device {
            Some(d) => self.devices.insert(d),
            None => !std::mem::replace(&mut self.all, true),
        }
    }

    /// Undoes a disable (a benchmark proved the device works); returns whether it was disabled.
    pub(super) fn enable(&mut self, device: Option<i32>) -> bool {
        match device {
            Some(d) => self.devices.remove(&d),
            None => std::mem::replace(&mut self.all, false),
        }
    }
}

#[cfg(target_os = "windows")]
fn dml_disable_state() -> &'static Mutex<DmlDisableState> {
    static SLOT: OnceLock<Mutex<DmlDisableState>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(DmlDisableState::default()))
}

#[cfg(target_os = "windows")]
pub(super) fn directml_disabled(device: Option<i32>) -> bool {
    dml_disable_state().lock_or_recover().is_disabled(device)
}

/// Marks a device (`None` = unknown, i.e. all) as unusable. Triggered when the first inference
/// hangs after rebuilding a DirectML session on a device switch; one timeout (<= 10 s) then
/// converges and rendering continues on CPU.
#[cfg(target_os = "windows")]
pub(crate) fn disable_directml(device: Option<i32>, reason: &str) {
    let newly = dml_disable_state().lock_or_recover().disable(device);
    if newly {
        let device_desc = describe_dml_device(device);
        log::error!(
            "ort_session: disabling DirectML for device {device_desc}: {reason}. \
             Rendering continues on CPU for that device; run the benchmark to re-test it."
        );
    }
}

/// No-op on non-Windows: the cross-platform dispatch in `nsf_hifigan_onnx` must be able to name
/// `disable_directml`, or the kernel would not compile on Linux / macOS.
#[cfg(not(target_os = "windows"))]
pub(crate) fn disable_directml(device: Option<i32>, reason: &str) {
    let _ = (device, reason);
}

/// Undoes a device disable (called when a benchmark proves it works). It must be undoable:
/// otherwise rendering stays on CPU until restart even though the benchmark just ran fine.
pub(crate) fn enable_directml(device: Option<i32>) {
    #[cfg(target_os = "windows")]
    {
        let was = dml_disable_state().lock_or_recover().enable(device);
        if was {
            let device_desc = describe_dml_device(device);
            log::warn!(
                "ort_session: DirectML re-enabled for device {device_desc} (a diagnostic run completed on it)"
            );
        }
    }
    #[cfg(not(target_os = "windows"))]
    let _ = device;
}

#[cfg(target_os = "windows")]
pub(super) fn describe_dml_device(device: Option<i32>) -> String {
    match device {
        Some(id) => format!("#{id}"),
        None => "(auto)".to_string(),
    }
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub(super) fn coreml_disabled() -> bool {
    COREML_DISABLED
        .get_or_init(|| std::sync::atomic::AtomicBool::new(false))
        .load(std::sync::atomic::Ordering::Relaxed)
}

pub fn disable_coreml(reason: &str) {
    log::warn!("ort_session: disabling CoreML EP for this process: {reason}");
    COREML_DISABLED
        .get_or_init(|| std::sync::atomic::AtomicBool::new(false))
        .store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Runtime override for EP choice. Set by `set_runtime_ep_override()`.
/// Takes precedence over the `HIFISHIFTER_ORT_EP` env var.
static RUNTIME_EP_OVERRIDE: OnceLock<Mutex<Option<String>>> = OnceLock::new();

/// Runtime override for DirectML device ID. Set by `set_runtime_dml_device_id()`.
/// Takes precedence over the `HIFISHIFTER_DML_DEVICE_ID` env var.
pub(super) static RUNTIME_DML_DEVICE_ID: OnceLock<Mutex<Option<i32>>> = OnceLock::new();

/// EP settings generation, incremented whenever `set_runtime_ep_override` /
/// `set_runtime_dml_device_id` actually change a value. Builders read it before and after a build
/// to detect and discard stale sessions (see each module's `get_or_init_shared_session`).
static EP_SETTINGS_GENERATION: AtomicU64 = AtomicU64::new(0);

/// Current EP settings generation.
pub fn ep_settings_generation() -> u64 {
    EP_SETTINGS_GENERATION.load(Ordering::Acquire)
}

/// Set the runtime EP override. Pass `None` to clear the override.
/// Process-wide switch of async session prewarming (default on). `update_ort_ep` rebuilds ONNX
/// sessions on detached threads; test processes must turn it off because the Windows test runner
/// exits without a shutdown hook and tears the process down while a prewarm thread is mid-build
/// (observed as an access-violation exit). Sessions are still built lazily on first use.
static ASYNC_SESSION_PREWARM: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(true);

/// Turns background session prewarming off/on (see [`ASYNC_SESSION_PREWARM`]).
pub fn set_async_session_prewarm(enabled: bool) {
    ASYNC_SESSION_PREWARM.store(enabled, std::sync::atomic::Ordering::Release);
}

/// Whether background session prewarming may start. Test processes of this crate always turn it
/// off (see [`ASYNC_SESSION_PREWARM`]); hosts call `set_async_session_prewarm(false)` explicitly.
/// The kernel's own test binary has no init point, and stray build threads would steal the global
/// build lease from the lease tests' 5 s budget.
pub fn async_session_prewarm_enabled() -> bool {
    if cfg!(test) {
        return false;
    }
    ASYNC_SESSION_PREWARM.load(std::sync::atomic::Ordering::Acquire)
}

pub fn set_runtime_ep_override(ep: Option<String>) {
    let mut guard = RUNTIME_EP_OVERRIDE
        .get_or_init(|| Mutex::new(None))
        .lock_or_recover();
    if guard.as_deref() != ep.as_deref() {
        EP_SETTINGS_GENERATION.fetch_add(1, Ordering::AcqRel);
        *guard = ep;
    }
}

/// Set the runtime DirectML device ID override. Pass `None` to clear.
pub fn set_runtime_dml_device_id(device_id: Option<i32>) {
    let mut guard = RUNTIME_DML_DEVICE_ID
        .get_or_init(|| Mutex::new(None))
        .lock_or_recover();
    if *guard != device_id {
        EP_SETTINGS_GENERATION.fetch_add(1, Ordering::AcqRel);
        *guard = device_id;
    }
}

/// Default EP for each role when nothing is explicitly configured. Only HNSEP (Separator)
/// deviates (CPU): CoreML wins on short clips (1.29x at 2 s, ~2.0-2.4x up to 45 s) but degrades
/// past ~45-50 s (0.75x at 50 s, 0.65x at 60 s), so users opt in with
/// `HIFISHIFTER_HNSEP_ORT_EP=coreml`.
///
/// TODO: pick the EP by input length (CPU above ~40 s), or find the root cause of
/// the CoreML long-input regression, and then flip this default.
///
/// Measurements and methodology: `docs/hifigan-gpu-acceleration.md` §4.1.
fn default_ep_for_role(role: OrtSessionRole) -> &'static str {
    match role {
        OrtSessionRole::Separator => "cpu",
        OrtSessionRole::Vocoder | OrtSessionRole::PitchDetector | OrtSessionRole::Game => "auto",
    }
}

/// Resolve the EP choice for one model, in priority order:
/// 1. Per-model env var (e.g. `HIFISHIFTER_HNSEP_ORT_EP=coreml`) — an
///    explicit, per-model request always wins, including for HNSEP.
/// 2. The process-wide runtime override (set only by the UI settings; the
///    benchmark passes its EP as an argument instead — see
///    [`build_ort_session_with_ep`]).
/// 3. The global `HIFISHIFTER_ORT_EP` env var.
/// 4. The role's default (see [`default_ep_for_role`]).
pub(super) fn ep_choice_for_role(role: OrtSessionRole) -> String {
    // A CPU-only pin outranks every other preference: the UI default `"auto"` is pushed into
    // `RUNTIME_EP_OVERRIDE` on the first `ui_settings_apply::apply()` and would replace the pin.
    if cpu_only_mode() {
        return "cpu".to_string();
    }

    // 1. Per-model env var — highest priority so a user can opt any single
    //    model (including HNSEP) onto the GPU even though its default is CPU.
    let role_env = match role {
        OrtSessionRole::Vocoder => crate::env_config::hifigan_ort_ep(),
        OrtSessionRole::PitchDetector => crate::env_config::fcpe_ort_ep(),
        OrtSessionRole::Separator => crate::env_config::hnsep_ort_ep(),
        OrtSessionRole::Game => crate::env_config::game_ort_ep(),
    };
    if let Some(v) = role_env {
        return v;
    }

    // 2. Runtime override (set via UI or benchmark)
    if let Some(ov) = RUNTIME_EP_OVERRIDE
        .get_or_init(|| Mutex::new(None))
        .lock()
        .ok()
        .and_then(|g| g.clone())
    {
        let ov = ov.to_ascii_lowercase();
        // HNSEP stays on its default unless the request names a concrete EP,
        // because its per-clip GPU gain does not repay the compile cost.
        if !matches!(role, OrtSessionRole::Separator)
            || !matches!(ov.as_str(), "auto" | "gpu" | "directml")
        {
            return ov;
        }
    }

    // 3. Global env var, else 4. the role default.
    global_env_ep_choice().unwrap_or_else(|| default_ep_for_role(role).to_string())
}

/// The global `HIFISHIFTER_ORT_EP` env var, normalised, when it is set to a
/// non-empty value.  `None` means "no global preference configured".
fn global_env_ep_choice() -> Option<String> {
    crate::env_config::ort_ep()
}

/// True when the process is explicitly pinned to CPU-only inference (`HIFISHIFTER_ORT_EP=cpu`,
/// used by headless CI runners and audio hosts). A pin means no GPU provider is probed and no GPU
/// session is built: neither the runtime override nor `diagnose_available_providers()` may bring
/// up Dawn/Tint (its threads corrupted the heap on a Lavapipe-only runner).
pub fn cpu_only_mode() -> bool {
    global_env_ep_choice().as_deref() == Some("cpu")
}

/// The global env var, defaulting to `"auto"`.  Only used for diagnostics.
pub(super) fn env_ep_choice() -> String {
    global_env_ep_choice().unwrap_or_else(|| "auto".to_string())
}
