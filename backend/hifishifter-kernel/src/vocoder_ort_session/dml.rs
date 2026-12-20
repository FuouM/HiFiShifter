//! DirectML specifics: device selection, session creation with a timeout and provider probe.
//!
//! Design notes: docs/backend/hifishifter-kernel/vocoder_ort_session/dml.md

#[cfg(target_os = "windows")]
use super::ep_registry::{describe_dml_device, env_ep_choice, RUNTIME_DML_DEVICE_ID};
#[cfg(target_os = "windows")]
use super::session_build::host_threads;
#[cfg(target_os = "windows")]
use super::smoke_test::{smoke_test_gpu_session, SMOKE_TEST_TIMEOUT};
#[cfg(target_os = "windows")]
use super::{disable_directml, OrtSessionRole};
#[cfg(target_os = "windows")]
use ort::session::builder::GraphOptimizationLevel;
#[cfg(target_os = "windows")]
use ort::session::Session;
#[cfg(target_os = "windows")]
use std::path::Path;
#[cfg(target_os = "windows")]
use std::sync::Mutex;

/// DirectML session creation (commit) timeout. ORT's `commit_from_file` has no timeout API and
/// commit itself can hang after a device switch; on timeout the creation is abandoned and the
/// caller falls back, so a hung commit never holds the global single-flight lock. CoreML does not
/// use this path (its first-inference timeout is relaxed by [`smoke_test_timeout`]).
#[cfg(target_os = "windows")]
fn dml_creation_timeout() -> std::time::Duration {
    SMOKE_TEST_TIMEOUT
}

/// Resolve the DirectML device ID to use, in priority order:
/// 1. Runtime override (set via UI/settings) — **only when the user pinned a GPU**
/// 2. `HIFISHIFTER_DML_DEVICE_ID` env var
/// 3. Auto-detect via DXGI: pick the GPU with most VRAM
///
/// # Device indices belong to this process, they are not identities
///
/// The step-1 runtime override is resolved by [`dml_device_index_for_key`] from the stable PCI
/// identity (`vendor:device`, see `dml_adapters::DmlAdapterInfo::stable_key`); what we get here
/// is this process's current DXGI index. The app and the VEGAS plugin process were measured with
/// swapped indices, so persisting an index would point one setting at two different cards.
///
/// Always returns an explicit device_id. This uses `with_device_id(n)`
/// which calls `SessionOptionsAppendExecutionProvider_DML` (old API).
/// The newer `SessionOptionsAppendExecutionProvider_DML2` (used by
/// filter/preference options when device_id is None) has been observed
/// to create DML devices with significantly worse performance on
/// Ada Lovelace (RTX 4060) GPUs despite passing HighPerformance hints.
/// The old API with explicit device_id performs consistently across
/// all GPU architectures tested (Ampere, Ada, Pascal).
// DirectML is a Windows-only EP: its only callers are the Windows session builders below, so it
// is not compiled elsewhere (dead code on CI).
#[cfg(target_os = "windows")]
pub(super) fn resolve_dml_device_id() -> Option<i32> {
    // 1. Runtime override (set via UI/settings) — already resolved to this
    //    process's DXGI index by `ui_settings_apply` (see `dml_device_index_for_key`).
    if let Some(id) = RUNTIME_DML_DEVICE_ID
        .get_or_init(|| Mutex::new(None))
        .lock()
        .ok()
        .and_then(|g| *g)
    {
        log::warn!("ort_session: DirectML device_id={id} (from the stored adapter key)");
        return Some(id);
    }
    // 2. Env var — explicit override, honoured for every choice.
    if let Some(id) = crate::env_config::dml_device_id() {
        log::warn!("ort_session: {}={id}", crate::env_config::DML_DEVICE_ID_ENV);
        return Some(id);
    }
    // 3. Auto-detect: pick the GPU with most VRAM.
    let adapters = crate::dml_adapters::enumerate_dml_adapters().adapters;
    if let Some(best) = adapters.first() {
        let device_id = best.device_id as i32;
        log::warn!(
            "ort_session: auto-detected DML device_id={device_id} name='{}' vram={}MB",
            best.name,
            best.dedicated_video_memory_mb
        );
        return Some(device_id);
    }
    // 4. No DXGI adapters — must rely on DML2 as last resort
    None
}

/// Which device DirectML lands on under the current settings (`None` = non-Windows, or no DXGI
/// adapter). Diagnostics must report the card actually used (a hard-coded device 0 contradicted
/// the real session on device 1).
pub fn effective_dml_device_id() -> Option<i32> {
    #[cfg(target_os = "windows")]
    {
        resolve_dml_device_id()
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}

/// Resolves the persisted stable device identity (`vendor:device`) into this process's DXGI
/// index. It can only happen after enumeration and must be done once per process (indices differ
/// between the app and the plugin process: `1` is the RTX 3050 in the app and the Intel UHD in the
/// plugin). Not found (card swapped / eGPU unplugged) returns `None` with a log line and the
/// caller falls back to auto detection (largest VRAM).
pub fn dml_device_index_for_key(key: &str) -> Option<i32> {
    #[cfg(target_os = "windows")]
    {
        let adapters = crate::dml_adapters::enumerate_dml_adapters().adapters;
        match adapters.iter().find(|a| a.stable_key() == key) {
            Some(adapter) => {
                log::warn!(
                    "ort_session: stored DirectML adapter {key} ('{}') is device_id={} in this process",
                    adapter.name,
                    adapter.device_id
                );
                Some(adapter.device_id as i32)
            }
            None => {
                log::warn!(
                    "ort_session: stored DirectML adapter {key} is not present on this system — falling back to auto-detect"
                );
                None
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = key;
        None
    }
}

/// Tries to register the DirectML EP (DirectX 12, Windows only) on a session builder. Registers
/// both DirectML and CPU explicitly so the partitioner plans the full EP assignment upfront and
/// produces fewer partition boundaries.
#[cfg(target_os = "windows")]
fn try_register_directml_ep(
    builder: ort::session::builder::SessionBuilder,
    role: OrtSessionRole,
    device_id: Option<i32>,
) -> Result<(ort::session::builder::SessionBuilder, &'static str), String> {
    // The device index is resolved by the caller: the disable latch is per device, so both must
    // be the same value.
    let dml = if let Some(id) = device_id {
        log::warn!("ort_session[{role:?}]: DirectML device_id={id} (old API)");
        ort::ep::DirectML::default().with_device_id(id).build()
    } else {
        // Last resort: no DXGI adapters found, fall back to DML2
        log::warn!("ort_session[{role:?}]: DirectML auto-select (DML2 fallback)");
        ort::ep::DirectML::default()
            .with_performance_preference(ort::ep::directml::PerformancePreference::HighPerformance)
            .with_device_filter(ort::ep::directml::DeviceFilter::Gpu)
            .build()
    };
    builder
        .with_execution_providers([dml])
        .map(|b| (b, "directml"))
        .map_err(|e| format!("enable DirectML EP failed: {e}"))
}

/// Build a DirectML session with optional strict mode (no CPU fallback).
#[cfg(target_os = "windows")]
pub(super) fn build_dml_session_inner(
    onnx_path: &Path,
    role: OrtSessionRole,
    choice: &str,
    strict: bool,
    device: Option<i32>,
) -> Result<(Session, String), String> {
    // Creation (including builder configuration) runs in a helper thread with a timeout: ORT's
    // `commit_from_file` has no timeout API and `SessionBuilder` is not Send, so configuration
    // must be in the same thread. Without the timeout a hung commit would hold the global
    // single-flight lock forever.
    let timeout = dml_creation_timeout();
    let path = onnx_path.to_path_buf();
    let choice_owned = choice.to_string();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("ort-dml-commit".to_string())
        .spawn(move || {
            let _ = tx.send(create_dml_session(
                &path,
                role,
                &choice_owned,
                strict,
                device,
            ));
        })
        .map_err(|e| format!("spawn DirectML session creation thread failed: {e}"))?;

    let (mut session, selected, threads, create_ms) = match rx.recv_timeout(timeout) {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => return Err(e),
        Err(_) => {
            // Creation timeout (strict and fallback alike): strict is expected to "fail fast" on
            // this model, so a timeout means a driver hang, not a capability issue; disable
            // DirectML so the fallback finishes on CPU, bounding the worst case to one ~10 s.
            disable_directml(
                device,
                &format!("DirectML session creation exceeded {timeout:?} (commit hung)"),
            );
            return Err(format!(
                "DirectML session creation timed out after {timeout:?} (ORT commit hung); falling back"
            ));
        }
    };

    // ── Detailed diagnostic logging ────────────────────────────────────
    log::warn!(
        "ort_session[{role:?}]: created session ep={selected} strict={strict} intra_threads={threads} commit_ms={create_ms}",
    );
    // Log session I/O metadata (names, shapes, types)
    for input in session.inputs() {
        log::warn!(
            "ort_session[{:?}]:   input name='{}' dtype={:?}",
            role,
            input.name(),
            input.dtype()
        );
    }
    for output in session.outputs() {
        log::warn!(
            "ort_session[{:?}]:   output name='{}' dtype={:?}",
            role,
            output.name(),
            output.dtype()
        );
    }

    // The GAME estimator graph has DirectML/CPU boundaries and depends on joint boundaries/maskN
    // semantics: a synthetic all-true pre-check triggers an access violation in ORT's native
    // layer, while real inputs partition fine. Same as HachiTune's DirectML path: register the
    // provider and use real model inputs, with no synthetic smoke test for such multi-graph models.
    if role == OrtSessionRole::Game {
        log::warn!(
            "ort_session[{role:?}]: skipping synthetic DirectML smoke test; validation uses the GAME graph's real inputs"
        );
        return Ok((session, selected.to_string()));
    }

    match smoke_test_gpu_session(session, role, "DirectML", device) {
        Ok(s) => session = s,
        Err(e) => {
            log::error!("ort_session[{role:?}]: DirectML smoke test failed, discarding session and falling back to CPU: {e}");
            return Err(e);
        }
    }

    Ok((session, selected.to_string()))
}

/// Configures and creates a DirectML session inside the helper thread (`SessionBuilder` is not
/// Send); called from [`build_dml_session_inner`] so a creation timeout can be applied.
#[cfg(target_os = "windows")]
fn create_dml_session(
    onnx_path: &Path,
    role: OrtSessionRole,
    choice: &str,
    strict: bool,
    device: Option<i32>,
) -> Result<(Session, &'static str, usize, u128), String> {
    let builder =
        Session::builder().map_err(|e| format!("create ort session builder failed: {e}"))?;

    let (builder, selected) = try_register_directml_ep(builder, role, device)?;

    let device_desc = describe_dml_device(device);
    log::warn!(
        "ort_session[{role:?}]: model={} ep={selected} device={device_desc} strict={strict} (choice={choice}, global_env={})",
        onnx_path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default(),
        env_ep_choice(),
    );

    // GAME is a chain of five independent graphs with dynamic axes and CPU/DirectML partition
    // boundaries: keep ORT's normal graph optimization and memory pattern (as HachiTune does),
    // no device-allocated initializers.
    if role == OrtSessionRole::Game {
        let cores = host_threads(
            std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4)
                .max(2),
        );
        let mut builder = builder
            .with_optimization_level(GraphOptimizationLevel::All)
            .map_err(|e| format!("set GAME graph optimization level failed: {e}"))?
            .with_memory_pattern(true)
            .map_err(|e| format!("enable GAME memory pattern failed: {e}"))?
            .with_parallel_execution(true)
            .map_err(|e| format!("enable GAME parallel execution failed: {e}"))?
            .with_inter_threads(2)
            .map_err(|e| format!("set GAME inter-op threads failed: {e}"))?
            .with_intra_threads(cores)
            .map_err(|e| format!("set GAME intra-op threads failed: {e}"))?;
        let t_create = std::time::Instant::now();
        let session = builder
            .commit_from_file(onnx_path)
            .map_err(|e| format!("load GAME ONNX into DirectML session failed: {e}"))?;
        return Ok((session, selected, cores, t_create.elapsed().as_millis()));
    }

    // ── DirectML-specific config ────────────────────────────────────────
    let builder = builder
        .with_optimization_level(GraphOptimizationLevel::Disable)
        .map_err(|e| format!("set graph optimization level failed: {e}"))?
        .with_memory_pattern(false)
        .map_err(|e| format!("set memory pattern failed: {e}"))?
        .with_device_allocated_initializers()
        .map_err(|e| format!("enable device allocated initializers failed: {e}"))?
        .with_flush_to_zero()
        .map_err(|e| format!("enable flush-to-zero failed: {e}"))?
        .with_prepacking(false)
        .map_err(|e| format!("disable prepacking failed: {e}"))?
        // Override dynamic dimensions to fixed values: DirectML performs best when shapes are
        // known at creation time (dynamic dimensions force generic kernels).
        //
        // Vocoder only: these overrides depend on the model's exported dimension names
        // (`batch` by name, `time` by denotation). NSF-HiFiGAN / FCPE use `batch` / `time`, while
        // the HNSEP mask-only model uses `batch_size` / `n_frames` (verified), so they would be
        // no-ops there; and if HNSEP's axis were ever renamed to `time`, 4096 would silently
        // mismatch its `n_frames % 32 == 0` requirement. So gate explicitly by role: only
        // vocoder / pitch detection pin `time`.
        .with_dimension_override("batch", 1)
        .map_err(|e| format!("override batch dim failed: {e}"))?;

    // `time` is pinned per role separately (`builder` is an immutable binding here, so a mutable
    // rebinding adds this conditional builder step).
    let mut builder = builder;
    if matches!(
        role,
        OrtSessionRole::Vocoder | OrtSessionRole::PitchDetector
    ) {
        builder = builder
            .with_dimension_override_by_denotation("time", 4096)
            .map_err(|e| format!("override time dim failed: {e}"))?;
    }

    if strict {
        // Disable CPU fallback: if any op cannot run on DirectML, creation fails; on success the
        // whole graph runs on GPU with zero partition boundaries (key for Pascal GPUs).
        builder = builder
            .with_disable_cpu_fallback()
            .map_err(|e| format!("disable cpu fallback failed: {e}"))?;
    } else {
        builder = builder
            .with_parallel_execution(true)
            .map_err(|e| format!("enable parallel execution failed: {e}"))?
            .with_inter_threads(2)
            .map_err(|e| format!("set inter threads failed: {e}"))?;
    }

    // ── Thread config ───────────────────────────────────────────────────
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .max(2);
    let threads = host_threads(if strict {
        // Strict mode: ALL ops on GPU. CPU threads are irrelevant —
        // keep 2 to avoid overhead.
        2
    } else {
        // Fallback mode: CPU handles unsupported ops.
        // Max threads for fastest CPU fallback throughput.
        cores.max(4)
    });

    builder = builder
        .with_intra_threads(threads)
        .map_err(|e| format!("set intra op threads failed: {e}"))?;

    let t_create = std::time::Instant::now();
    let session = builder
        .commit_from_file(onnx_path)
        .map_err(|e| format!("load onnx into ort session failed: {e}"))?;
    let create_ms = t_create.elapsed().as_millis();

    Ok((session, selected, threads, create_ms))
}

/// Quick check: try registering DirectML EP on a temporary session builder.
/// Returns true if DirectML EP is available in the loaded ORT binary.
#[cfg(target_os = "windows")]
pub(super) fn probe_directml_ep_available() -> bool {
    match Session::builder() {
        Ok(builder) => {
            let ep = ort::ep::DirectML::default().build();
            builder.with_execution_providers([ep]).is_ok()
        }
        Err(_) => false,
    }
}

/// Stub: DirectML EP not compiled in.
#[cfg(not(target_os = "windows"))]
pub(super) const fn probe_directml_ep_available() -> bool {
    false
}
