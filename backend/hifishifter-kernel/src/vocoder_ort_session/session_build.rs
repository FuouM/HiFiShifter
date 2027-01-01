//! Session construction policy: EP choice per platform, CPU / WebGPU / CoreML builders, thread
//! budgets and GPU diagnostics.
//!
//! Design notes: docs/backend/hifishifter-kernel/vocoder_ort_session/session_build.md

#[cfg(target_os = "windows")]
use super::dml::{build_dml_session_inner, resolve_dml_device_id};
use super::dml::{effective_dml_device_id, probe_directml_ep_available};
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
use super::ep_registry::coreml_disabled;
#[cfg(any(
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
use super::ep_registry::webgpu_disabled;
use super::ep_registry::{cpu_only_mode, env_ep_choice, ep_choice_for_role};
#[cfg(target_os = "windows")]
use super::ep_registry::{describe_dml_device, directml_disabled};
#[cfg(any(
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
use super::smoke_test::smoke_test_gpu_session;
use super::OrtSessionRole;
use crate::ort::init::ensure_ort_backend;
use ort::session::builder::GraphOptimizationLevel;
use ort::session::Session;
use serde::Serialize;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Builds a CoreML execution provider with the options that make NSF-HiFiGAN compile reliably on
/// Apple Silicon: `MLProgram` format (more operators), `CPUAndGPU`, dynamic input shapes (static
/// shapes measured ~1.7x slower than CPU), and a persistent model cache (compiling takes tens of
/// seconds).
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn build_coreml_ep(role: OrtSessionRole) -> ort::ep::CoreML {
    use ort::ep::coreml::{ComputeUnits, ModelFormat};

    let mut ep = ort::ep::CoreML::default()
        // GPU instead of the Neural Engine: HiFi-GAN's ConvTranspose upsampling layers are known
        // to hang the ANE compiler; CPUAndGPU keeps the model on the Metal GPU.
        .with_compute_units(ComputeUnits::CPUAndGPU)
        /*
         * GAME encoder 的 MLProgram 分区在 `ffn1/ln2/MatMul` 上实测报
         * `Compute MatMul dimension mismatch`；同一个模型用旧的
         * NeuralNetwork 格式可以通过 CoreML 自检，并与 WebGPU 结果一致。
         *
         * 只对 GAME 切换格式：HiFi-GAN 等既有模型继续用 MLProgram，避免
         * 无证据地改变已经稳定的 GPU 路径。
         */
        .with_model_format(if role == OrtSessionRole::Game {
            ModelFormat::NeuralNetwork
        } else {
            ModelFormat::MLProgram
        })
        // Keep FP32 accumulation (HiFi-GAN quality is sensitive to low-precision accumulation).
        .with_low_precision_accumulation_on_gpu(false)
        // Every role keeps the model's dynamic `batch`/`time` axes (static shapes: ~1.7x slower).
        .with_static_input_shapes(false);

    // Cache compiled CoreML programs under ~/Library/Caches/HiFiShifter; without a cache
    // directory, continue (purely an optimization).
    if let Some(home) = std::env::var_os("HOME") {
        let cache = std::path::PathBuf::from(home)
            .join("Library")
            .join("Caches")
            .join("HiFiShifter")
            // Versioned separately from the old ORT 1.24 cache: artifacts of the previous runtime
            // must not be loaded by the new build.
            .join("coreml-ort1.28");
        if std::fs::create_dir_all(&cache).is_ok() {
            // with_model_cache_dir takes `impl ToString`, so convert the PathBuf explicitly.
            ep = ep.with_model_cache_dir(cache.to_string_lossy().into_owned());
        }
    }

    ep
}

// ── EP registration helpers ──────────────────────────────────────────────

/// Tries to register the WebGPU EP (Dawn: Vulkan on Linux, Metal on macOS) on a session builder.
/// Not compiled on Windows (Dawn/D3D12 can crash during device initialization; Windows uses
/// DirectML). On WSL2 it falls back to CPU if Dawn finds no usable Vulkan device.
#[cfg(any(
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
fn try_register_webgpu_ep(
    builder: ort::session::builder::SessionBuilder,
    _role: OrtSessionRole,
) -> Result<(ort::session::builder::SessionBuilder, &'static str), String> {
    // Detect WSL2 for diagnostic purposes
    let is_wsl = is_wsl2();

    // On Linux, Dawn uses Vulkan: configure it explicitly and disable features that misbehave on
    // software renderers. On Windows Dawn auto-selects D3D12 and no backend is forced (a wrong
    // option string can crash Dawn).
    //
    // IMPORTANT: registration calls into Dawn native code and can crash at the C level; the
    // catch_unwind below cannot catch SIGSEGV, so never auto-probe WebGPU on Windows.
    let wgpu = {
        let result = std::panic::catch_unwind(|| {
            if cfg!(target_os = "linux") {
                ort::ep::WebGPU::default()
                    .with_dawn_backend_type(ort::ep::webgpu::DawnBackendType::Vulkan)
                    .with_validation_mode(ort::ep::webgpu::ValidationMode::Disabled)
                    .with_enable_graph_capture(false)
                    .build()
            } else {
                ort::ep::WebGPU::default().build()
            }
        });
        match result {
            Ok(ep) => ep,
            Err(panic) => {
                let msg = format!(
                    "WebGPU EP build panicked: {}",
                    panic.downcast_ref::<&str>().copied().unwrap_or("unknown")
                );
                log::warn!("ort_session: {msg}");
                return Err(msg);
            }
        }
    };

    let wsl_note = if is_wsl {
        " (WSL2: Vulkan may not be available; ensure mesa-vulkan-drivers are installed)"
    } else {
        ""
    };

    // Wrap the actual EP registration in catch_unwind as well.
    // Dawn init happens inside with_execution_providers() → register().
    let register_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        builder.with_execution_providers([wgpu.clone()])
    }));

    match register_result {
        Ok(Ok(b)) => {
            log::info!("ort_session: WebGPU EP registered successfully{wsl_note}");
            Ok((b, "webgpu"))
        }
        Ok(Err(e)) => {
            let msg = format!("WebGPU EP registration failed: {e}{wsl_note}");
            log::error!("ort_session: {msg}");
            Err(msg)
        }
        Err(panic) => {
            let msg = format!(
                "WebGPU EP registration panicked (likely Dawn/D3D12 init crash): {}{wsl_note}",
                panic.downcast_ref::<&str>().copied().unwrap_or("unknown")
            );
            log::warn!("ort_session: {msg}");
            log_vulkan_diagnostics();
            Err(msg)
        }
    }
}

/// Stub: WebGPU EP not compiled on this platform (Windows, Linux ARM64, macOS x86_64).
/// On these platforms, DirectML (Windows) or CPU fallback is used instead.
#[cfg(not(any(
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
)))]
#[allow(dead_code)] // call sites live in linux-x86_64 / macos-ARM64 branches only
fn try_register_webgpu_ep(
    builder: ort::session::builder::SessionBuilder,
    _role: OrtSessionRole,
) -> Result<(ort::session::builder::SessionBuilder, &'static str), String> {
    let _ = (builder, _role);
    Err("WebGPU EP is not compiled on this platform. Use DirectML (Windows) or CPU.".to_string())
}

/// Tries to register the CoreML EP on a session builder (macOS ARM64): the primary GPU path on
/// Apple Silicon, using Core ML instead of Dawn/WebGPU.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn try_register_coreml_ep(
    builder: ort::session::builder::SessionBuilder,
    role: OrtSessionRole,
) -> Result<(ort::session::builder::SessionBuilder, &'static str), String> {
    let build_result = std::panic::catch_unwind(|| build_coreml_ep(role).build());
    let ep = match build_result {
        Ok(ep) => ep,
        Err(panic) => {
            let msg = format!(
                "CoreML EP build panicked: {}",
                panic.downcast_ref::<&str>().copied().unwrap_or("unknown")
            );
            log::error!("ort_session: {msg}");
            return Err(msg);
        }
    };

    let register_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        builder.with_execution_providers([ep.clone()])
    }));

    match register_result {
        Ok(Ok(b)) => {
            log::info!("ort_session: CoreML EP registered successfully");
            Ok((b, "coreml"))
        }
        Ok(Err(e)) => {
            let msg = format!("CoreML EP registration failed: {e}");
            log::error!("ort_session: {msg}");
            Err(msg)
        }
        Err(panic) => {
            let msg = format!(
                "CoreML EP registration panicked: {}",
                panic.downcast_ref::<&str>().copied().unwrap_or("unknown")
            );
            log::warn!("ort_session: {msg}");
            Err(msg)
        }
    }
}

/// Whether we run under WSL2 (no native hardware Vulkan; GPU access is D3D12 passthrough via
/// /dev/dxg, and Mesa Lavapipe is slow with limited SPIR-V support).
#[allow(dead_code)] // call sites live in linux-x86_64-only branches
fn is_wsl2() -> bool {
    if cfg!(target_os = "linux") {
        if let Ok(version) = std::fs::read_to_string("/proc/version") {
            return version.to_lowercase().contains("microsoft")
                || version.to_lowercase().contains("wsl");
        }
    }
    false
}

/// Emit diagnostic info about the Vulkan environment. Helps debug
/// WebGPU/Dawn initialization failures, especially in WSL2 where
/// Vulkan ICD availability is limited.
#[allow(dead_code)] // call sites live in linux-x86_64-only branches
fn log_vulkan_diagnostics() {
    // Check for Vulkan ICDs
    for icd_dir in ["/usr/share/vulkan/icd.d", "/etc/vulkan/icd.d"] {
        if let Ok(entries) = std::fs::read_dir(icd_dir) {
            log::warn!(
                "ort_session: vulkan ICD dir {icd_dir}: {} entries",
                entries.count()
            );
        }
    }
    // Check if /dev/dxg is present (WSL2 D3D12 passthrough)
    if std::path::Path::new("/dev/dxg").exists() {
        log::warn!("ort_session: WSL2 D3D12 passthrough (/dev/dxg) is available — WebGPU/Dawn cannot use this on Linux (Vulkan backend only)");
    }
    if is_wsl2() {
        log::warn!("ort_session: WSL2 detected — Vulkan hardware acceleration is not available from the Windows GPU driver.");
        log::warn!("ort_session: Only Mesa Lavapipe (software Vulkan) may be available, which is slow and may lack required Dawn features.");
        log::warn!("ort_session: For GPU acceleration on WSL2, use the Windows build of HiFiShifter with DirectML instead.");
    }
}

/// Builds an ORT session with the full optimization policy (all three models call this).
/// EP priority for choice="auto": Windows DirectML then CPU; Linux WebGPU then CPU; macOS ARM64
/// CoreML, WebGPU, then CPU. WebGPU on Windows only when explicitly selected (Dawn/D3D12 probing
/// can crash). Returns `(Session, selected_ep_name)`.
pub fn build_ort_session(
    onnx_path: &Path,
    role: OrtSessionRole,
) -> Result<(Session, String), String> {
    build_ort_session_with_ep(onnx_path, role, None)
}

/// Same as [`build_ort_session`] but with an explicit EP and no process-level setting changed
/// (the benchmark must not touch `RUNTIME_EP_OVERRIDE`, whose setter advances
/// `EP_SETTINGS_GENERATION` and would make the render side rebuild its sessions).
pub fn build_ort_session_with_ep(
    onnx_path: &Path,
    role: OrtSessionRole,
    ep_override: Option<&str>,
) -> Result<(Session, String), String> {
    build_session_inner(onnx_path, role, ep_override, false)
        .map(|(session, ep, _device)| (session, ep))
}

/// One-off session for diagnostics / benchmarks, with the DirectML device it actually landed on.
pub struct DiagnosticSession {
    pub session: Session,
    /// The EP actually in effect (`"directml"` / `"cpu"` / ...).
    pub ep: String,
    /// DirectML device the session was built on (`None` for non-DirectML sessions).
    pub dml_device_id: Option<i32>,
}

/// Builds a diagnostic session: explicit EP, ignoring the process-level DirectML disable latch
/// (the benchmark's whole point is to answer "does this card work"; a latch-blocked run silently
/// got a CPU session). After a successful run, callers should undo the latch with
/// [`enable_directml`].
pub fn build_diagnostic_session(
    onnx_path: &Path,
    role: OrtSessionRole,
    ep: &str,
) -> Result<DiagnosticSession, String> {
    let (session, ep, dml_device_id) = build_session_inner(onnx_path, role, Some(ep), true)?;
    Ok(DiagnosticSession {
        session,
        ep,
        dml_device_id,
    })
}

/// Whether a DirectML choice first attempts the strict (no CPU EP fallback) probe. Only an
/// explicit GPU request pays for it: in `auto` the probe is expected to fail on graphs with
/// CPU-only nodes, and ONNX Runtime prints that expected failure as a native error on stderr.
#[cfg(target_os = "windows")]
pub(super) fn should_probe_strict_directml(role: OrtSessionRole, choice: &str) -> bool {
    role != OrtSessionRole::Game && choice != "auto"
}

/// The actual session build. `bypass_disable_latch` is only set by [`build_diagnostic_session`]:
/// the render path must honor "this device hung before", the diagnostic path must re-verify it.
fn build_session_inner(
    onnx_path: &Path,
    role: OrtSessionRole,
    ep_override: Option<&str>,
    bypass_disable_latch: bool,
) -> Result<(Session, String, Option<i32>), String> {
    // Non-Windows has no DirectML latch; the parameter keeps call sites the same shape.
    #[cfg(not(target_os = "windows"))]
    let _ = bypass_disable_latch;
    ensure_ort_backend();
    let choice = if cpu_only_mode() {
        // Explicit overrides must not bypass the process-wide CPU-only pin either.
        "cpu".to_string()
    } else {
        match ep_override {
            Some(ep) => ep.trim().to_ascii_lowercase(),
            None => ep_choice_for_role(role),
        }
    };

    // Only an explicit "cpu" choice short-circuits here (HNSEP's default is "cpu", but a per-model
    // override such as HIFISHIFTER_HNSEP_ORT_EP=coreml must reach the GPU path).
    if choice == "cpu" {
        return build_cpu_session(onnx_path, role, &choice).map(|(s, ep)| (s, ep, None));
    }

    // ── Windows: DirectML first (proven stable, no crash risk) ─────────
    #[cfg(target_os = "windows")]
    if choice == "auto" || choice == "directml" || choice == "gpu" {
        // Resolve the device once: the latch is per device, so building and bookkeeping must use
        // the same value.
        let device = resolve_dml_device_id();
        if !bypass_disable_latch && directml_disabled(device) {
            let device_desc = describe_dml_device(device);
            log::warn!(
                "ort_session[{role:?}]: DirectML is disabled for device {device_desc} in this process (an earlier first inference timed out) — using CPU. Run the benchmark to re-test that device."
            );
            return build_cpu_session(onnx_path, role, &choice).map(|(s, ep)| (s, ep, None));
        }
        // DirectML strict mode first, then with fallback. GAME's estimator deliberately places
        // some nodes on CPU and strict mode crashes ORT's partitioner natively, so that graph is
        // built directly with CPU fallback (as HachiTune does). `auto` skips the probe too.
        if should_probe_strict_directml(role, &choice) {
            match build_dml_session_inner(onnx_path, role, &choice, true, device) {
                Ok((session, ep)) => return Ok((session, ep, device)),
                // Not ERROR: this is the result of a policy attempt, not a failure. Strict mode
                // needs the whole graph on DirectML and is rejected by any CPU-only node; the
                // fallback build right after usually succeeds, so logging ERROR would mislead.
                Err(e) => log::info!(
                    "ort_session[{role:?}]: strict DirectML unavailable, using DirectML with CPU fallback: {e}"
                ),
            }
        } else if choice == "auto" {
            log::debug!(
                "ort_session[{role:?}]: auto: DirectML with CPU fallback (strict probe skipped; set HIFISHIFTER_ORT_EP=directml to try strict)"
            );
        }
        // A smoke timeout marks the device unusable (see disable_directml): the second attempt
        // skips building and goes to CPU, avoiding a second timeout freeze.
        if !bypass_disable_latch && directml_disabled(device) {
            let device_desc = describe_dml_device(device);
            log::warn!(
                "ort_session[{role:?}]: DirectML disabled for device {device_desc} after strict-attempt timeout — using CPU"
            );
            return build_cpu_session(onnx_path, role, &choice).map(|(s, ep)| (s, ep, None));
        }
        match build_dml_session_inner(onnx_path, role, &choice, false, device) {
            Ok((session, ep)) => return Ok((session, ep, device)),
            Err(e) => log::error!("ort_session[{role:?}]: DirectML with fallback failed: {e}"),
        }
    }

    // ── Windows: WebGPU not compiled (uses DirectML instead) ──────────
    #[cfg(target_os = "windows")]
    if choice == "webgpu" {
        log::warn!("ort_session[{role:?}]: WebGPU is not available on Windows. Use DirectML ('auto' or 'directml' or 'gpu') for GPU acceleration, or 'cpu' for CPU-only.");
        // Fall through to CPU below.
    }

    // ── Linux x86_64: WebGPU first, then CPU ───────────────────────────
    // NOTE: Linux ARM64 has no webgpu feature (no prebuilt ORT for aarch64+wgpu). WSL2 is skipped
    // because Dawn/Vulkan init hangs at shutdown.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    if (choice == "auto" || choice == "webgpu" || choice == "gpu") && !is_wsl2() {
        if webgpu_disabled() {
            log::warn!(
                "ort_session[{role:?}]: WebGPU is disabled in this process (an earlier inference timed out) — using CPU. Run the benchmark to re-test."
            );
        } else {
            match Session::builder() {
                Ok(builder) => match try_register_webgpu_ep(builder, role) {
                    Ok((b, ep)) => {
                        let session = build_gpu_session_finalize(b, onnx_path, role, "WebGPU")?;
                        return Ok((session, ep.to_string(), None));
                    }
                    Err(e) => {
                        log::warn!("ort_session[{role:?}]: WebGPU unavailable — {e}");
                        log_vulkan_diagnostics();
                    }
                },
                Err(e) => {
                    log::error!(
                        "ort_session[{role:?}]: failed to create session builder for WebGPU — {e}"
                    );
                    log_vulkan_diagnostics();
                }
            }
        }
    }

    // ── Fallback: CPU ──────────────────────────────────────────────────
    // macOS ARM64: CoreML (Neural Engine/GPU) first, WebGPU fallback, then CPU.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    if choice == "auto"
        || choice == "coreml"
        || choice == "webgpu"
        || choice == "gpu"
        || choice == "directml"
    {
        // CoreML is the primary GPU path on Apple Silicon; an explicit "webgpu" selection skips it.
        // Dynamic `batch`/`time` axes are kept deliberately (pinning `time` was ~1.7x slower).
        if choice != "webgpu" && !coreml_disabled() {
            match Session::builder() {
                Ok(builder) => {
                    match try_register_coreml_ep(builder, role) {
                        Ok((b, ep)) => {
                            match build_gpu_session_finalize(b, onnx_path, role, "CoreML") {
                            Ok(session) => return Ok((session, ep.to_string(), None)),
                            Err(e) => log::error!(
                                "ort_session[{role:?}]: CoreML session creation failed (will try WebGPU): {e}"
                            ),
                        }
                        }
                        Err(e) => log::error!("ort_session[{role:?}]: CoreML unavailable: {e}"),
                    }
                }
                Err(e) => log::error!(
                    "ort_session[{role:?}]: failed to create session builder for CoreML: {e}"
                ),
            }
        }
        if !webgpu_disabled() {
            match Session::builder() {
                Ok(builder) => match try_register_webgpu_ep(builder, role) {
                    Ok((b, ep)) => match build_gpu_session_finalize(b, onnx_path, role, "WebGPU") {
                        Ok(session) => return Ok((session, ep.to_string(), None)),
                        Err(e) => log::error!(
                            "ort_session[{role:?}]: WebGPU session creation failed (will try CPU): {e}"
                        ),
                    },
                    Err(e) => log::error!("ort_session[{role:?}]: WebGPU unavailable: {e}"),
                },
                Err(e) => {
                    log::error!(
                        "ort_session[{role:?}]: failed to create session builder for WebGPU: {e}"
                    )
                }
            }
        } else {
            log::warn!(
                "ort_session[{role:?}]: WebGPU is disabled in this process (an earlier inference timed out) — using CPU. Run the benchmark to re-test."
            );
        }
    }

    build_cpu_session(onnx_path, role, &choice).map(|(session, ep)| (session, ep, None))
}

/// Finalize a GPU session (CoreML / WebGPU) with appropriate optimization
/// settings, then smoke-test it so broken GPU backends fall back to CPU early.
#[cfg(any(
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
fn build_gpu_session_finalize(
    mut builder: ort::session::builder::SessionBuilder,
    onnx_path: &Path,
    role: OrtSessionRole,
    ep_name: &str,
) -> Result<Session, String> {
    let model_name = onnx_path
        .file_name()
        .map(|n| n.to_string_lossy())
        .unwrap_or_default();
    log::info!(
        "ort_session[{role:?}]: model={model_name} ep={ep_name} (global_env={})",
        env_ep_choice(),
    );

    let coreml_session = ep_name == "CoreML";
    builder = builder
        .with_optimization_level(GraphOptimizationLevel::Level3)
        .map_err(|e| format!("set graph optimization level failed: {e}"))?
        // CoreML MLProgram sessions have their own execution queues.  ORT's
        // CPU memory-pattern/parallel-execution optimizers have been observed
        // to leave CoreML sessions stuck on repeated runs, so disable both for
        // CoreML and let Apple's runtime manage its buffers.
        .with_memory_pattern(!coreml_session)
        .map_err(|e| format!("set memory pattern failed: {e}"))?
        .with_parallel_execution(!coreml_session)
        .map_err(|e| format!("set parallel execution failed: {e}"))?;

    // CoreML keeps ORT's default (`0`): the reference benchmark of the
    // dynamic-shape CoreML session was taken with this setting and it is the
    // configuration the ~59x real-time speedup (RTF ≈ 0.017) was measured on.
    let threads = if coreml_session {
        0
    } else {
        cpu_intra_threads(role)
    };
    builder = builder
        .with_intra_threads(threads)
        .map_err(|e| format!("set intra op threads failed: {e}"))?;

    let t_create = std::time::Instant::now();
    let mut session = builder.commit_from_file(onnx_path).map_err(|e| {
        let msg = format!("load onnx into {ep_name} ort session failed: {e}");
        log::warn!("ort_session[{role:?}]: {msg}");
        msg
    })?;
    let create_ms = t_create.elapsed().as_millis();

    log::info!(
        "ort_session[{role:?}]: created session ep={ep_name} intra_threads={threads} commit_ms={create_ms}",
    );

    // Log session I/O metadata
    for input in session.inputs() {
        log::info!(
            "ort_session[{:?}]:   input name='{}' dtype={:?}",
            role,
            input.name(),
            input.dtype()
        );
    }
    for output in session.outputs() {
        log::info!(
            "ort_session[{:?}]:   output name='{}' dtype={:?}",
            role,
            output.name(),
            output.dtype()
        );
    }

    // ── Smoke test: verify WebGPU can actually run inference ──────────
    // On some platforms (WSL2 with Lavapipe, headless systems, etc.)
    // the WebGPU EP registers successfully (Dawn finds a Vulkan device)
    // but compute shader execution fails at runtime.  Running a tiny
    // inference now catches this early and lets us fall back to CPU
    // instead of silently returning a broken session.
    match smoke_test_gpu_session(session, role, ep_name, None) {
        Ok(s) => session = s,
        Err(e) => {
            log::error!("ort_session[{role:?}]: {ep_name} smoke test failed, discarding session and falling back to CPU: {e}");
            return Err(e);
        }
    }

    Ok(session)
}

/// CPU thread budget cap during diagnostics (0 = unlimited). Benchmarks and prewarm run real
/// inference; a render-level budget (`cores/2`, 8 to 16 threads) would starve the real-time audio
/// thread. A process-level static because the value is read deep inside four builders
/// (`cpu_intra_threads`) and only set during `DiagnosticBudget`'s lifetime, when no new render
/// sessions are built.
pub(super) static DIAGNOSTIC_THREAD_CAP: AtomicUsize = AtomicUsize::new(0);

/// Depth of concurrent budget scopes: `enter` adds one, `Drop` subtracts one.
pub(super) static DIAGNOSTIC_BUDGET_DEPTH: AtomicUsize = AtomicUsize::new(0);

/// Thread budget lease during diagnostics: entering clamps the cap to `threads`, the last one to
/// leave clears it. Not "restore the old value on leave": startup prewarm threads of three models
/// overlap, and a restore-on-drop would leave the cap stuck at 2 (slowing every later session
/// rebuild 3-4x on multi-core machines; review round 5, P2-1). Count + last-one-out is safe.
pub struct DiagnosticBudget {
    _private: (),
}

impl DiagnosticBudget {
    /// Enters the diagnostic budget; `threads = 2` is recommended. With overlapping scopes the
    /// latest value wins (all current call sites use 2).
    pub fn enter(threads: usize) -> Self {
        DIAGNOSTIC_BUDGET_DEPTH.fetch_add(1, Ordering::AcqRel);
        DIAGNOSTIC_THREAD_CAP.store(threads.max(1), Ordering::Release);
        Self { _private: () }
    }
}

impl Drop for DiagnosticBudget {
    fn drop(&mut self) {
        if DIAGNOSTIC_BUDGET_DEPTH.fetch_sub(1, Ordering::AcqRel) == 1 {
            DIAGNOSTIC_THREAD_CAP.store(0, Ordering::Release);
        }
    }
}

/// Applies the diagnostic cap to the base budget (pure, unit-testable).
pub(super) fn apply_diagnostic_cap(base: usize, cap: usize) -> usize {
    if cap == 0 {
        base
    } else {
        base.min(cap).max(1)
    }
}

static HOST_THREAD_BUDGET: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
pub fn set_host_thread_budget(threads: usize) {
    HOST_THREAD_BUDGET.store(threads, std::sync::atomic::Ordering::Release);
}
pub(super) fn host_threads(threads: usize) -> usize {
    let cap = HOST_THREAD_BUDGET.load(std::sync::atomic::Ordering::Acquire);
    if cap == 0 || threads == 0 {
        threads
    } else {
        threads.min(cap.max(1))
    }
}

// Standalone defaults retain the platform policy; hosted sessions apply a cap.
fn cpu_intra_threads(role: OrtSessionRole) -> usize {
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .max(2);
    let base = match role {
        OrtSessionRole::Separator => cores,
        OrtSessionRole::Vocoder | OrtSessionRole::PitchDetector | OrtSessionRole::Game => {
            if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
                cores
            } else {
                (cores / 2).max(2)
            }
        }
    };
    host_threads(apply_diagnostic_cap(
        base,
        DIAGNOSTIC_THREAD_CAP.load(Ordering::Acquire),
    ))
}

/// Whole-clip HNSEP sizes vary with the material length, so the CPU arena/pattern would retain
/// huge intermediate blocks. Other models keep the reuse policy; ort-tract on Intel macOS does
/// not touch native-ORT-only configuration.
pub(super) fn cpu_memory_reuse(role: OrtSessionRole) -> bool {
    !matches!(role, OrtSessionRole::Separator)
        || cfg!(all(target_os = "macos", target_arch = "x86_64"))
}

/// Build a pure CPU session (used for "cpu" choice or fallback).
fn build_cpu_session(
    onnx_path: &Path,
    role: OrtSessionRole,
    choice: &str,
) -> Result<(Session, String), String> {
    build_cpu_session_with_memory_reuse(onnx_path, role, choice, cpu_memory_reuse(role))
}

/// Fixes graph optimization / threads / model and separates the allocation policy for short-input
/// oracle comparison; production entries choose by role.
pub(super) fn build_cpu_session_with_memory_reuse(
    onnx_path: &Path,
    role: OrtSessionRole,
    choice: &str,
    memory_reuse: bool,
) -> Result<(Session, String), String> {
    let mut builder =
        Session::builder().map_err(|e| format!("create ort session builder failed: {e}"))?;

    log::info!(
        "ort_session[{role:?}]: model={} ep=cpu (choice={choice}, global_env={})",
        onnx_path
            .file_name()
            .map(|n| n.to_string_lossy())
            .unwrap_or_default(),
        env_ep_choice(),
    );

    builder = builder
        .with_optimization_level(GraphOptimizationLevel::Level3)
        .map_err(|e| format!("set graph optimization level failed: {e}"))?
        .with_memory_pattern(memory_reuse)
        .map_err(|e| format!("set memory pattern failed: {e}"))?;

    if !memory_reuse {
        // Per ort-rc.13 ep/cpu.rs: only an explicit CPU(false) registration calls
        // DisableCpuMemArena; the default CPU keeps the arena, and turning off memory_pattern alone
        // does not release that large cache.
        builder = builder
            .with_execution_providers([ort::ep::CPU::default().with_arena_allocator(false).build()])
            .map_err(|e| format!("disable separator CPU arena failed: {e}"))?;
    }
    if matches!(role, OrtSessionRole::Separator) {
        // Enabled by explicit diagnostics only; the app / plugin do not produce ORT op logs, the
        // path comes from an isolated probe.
        if let Some(prefix) = crate::env_config::hnsep_ort_profile_prefix() {
            builder = builder
                .with_profiling(prefix)
                .map_err(|error| format!("enable separator operator profile failed: {error}"))?;
        }
    }

    let threads = cpu_intra_threads(role);
    builder = builder
        .with_intra_threads(threads)
        .map_err(|e| format!("set intra op threads failed: {e}"))?;

    let t_create = std::time::Instant::now();
    let session = builder
        .commit_from_file(onnx_path)
        .map_err(|e| format!("load onnx into ort session failed: {e}"))?;
    let create_ms = t_create.elapsed().as_millis();

    log::info!(
        "ort_session[{role:?}]: created session ep=cpu intra_threads={threads} commit_ms={create_ms}",
    );

    Ok((session, "cpu".to_string()))
}

// ─── GPU Diagnostic & Provider Enumeration ────────────────────────────────

/// Diagnostic info about GPU setup for user-facing reporting.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GpuDiagnostic {
    /// List of all ONNX Runtime execution provider names available in the DLL.
    pub available_providers: Vec<String>,
    /// The EP that was actually selected (e.g. "webgpu", "directml", "cpu").
    pub selected_ep: String,
    /// GPU device ID that was requested (from env or default 0).
    pub gpu_device_id: i32,
    /// The ONNX Runtime build info string.
    pub ort_build_info: String,
}

/// Enumerates available ONNX Runtime execution providers by querying ORT. NOTE: WebGPU is only
/// probed on Linux x86_64 and macOS ARM64 (Vulkan/Metal are safe); on Windows probing can crash
/// natively, so WebGPU there is only used when explicitly selected.
pub fn diagnose_available_providers() -> Vec<String> {
    ensure_ort_backend();
    let mut providers = vec!["CPUExecutionProvider".to_string()];

    // WebGPU — compiled on Linux x86_64 / macOS ARM64 only.
    // Excluded: Windows (Dawn/D3D12 crash risk), Linux ARM64 (no prebuilt binary),
    //           WSL2 (Vulkan not available; Dawn init hangs at shutdown).
    // Three wordings because "not compiled in", "compiled but skipped" and "compiled but probe
    // failed" need different next steps. Only the log distinguishes them; `available_providers`
    // stays unchanged (it is read by the UI and diagnostic bundles).
    #[cfg(any(
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    ))]
    {
        if cpu_only_mode() {
            // Merely registering the WebGPU EP starts Dawn/Tint and its
            // shader-compiler threads.  On a headless runner that corrupts
            // the heap, so a CPU-only pin must not even *enumerate* GPUs.
            log::warn!("[ort] webgpu: skipped(HIFISHIFTER_ORT_EP=cpu)");
        } else if cfg!(target_os = "linux") && is_wsl2() {
            log::warn!(
                "[ort] webgpu: skipped(wsl2) — dawn needs a real vulkan device, \
                 WSL2 only exposes the d3d12 passthrough"
            );
        } else if probe_webgpu_ep_available() {
            log::warn!("[ort] webgpu: available");
            providers.push("WebGpuExecutionProvider".to_string());
        } else {
            log::warn!("[ort] webgpu: probe-failed(dawn could not register this ep)");
        }
    }

    // CoreML -- macOS ARM64 only (Apple Neural Engine / GPU).
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    if !cpu_only_mode() && probe_coreml_ep_available() {
        providers.push("CoreMLExecutionProvider".to_string());
    }

    // DirectML — Windows only
    if !cpu_only_mode() && probe_directml_ep_available() {
        providers.push("DmlExecutionProvider".to_string());
    }

    providers
}

/// Quick check: registers the WebGPU EP on a temporary builder (true if available). Wrapped in
/// catch_unwind because Dawn can crash; compiled on Linux/macOS ARM only.
#[cfg(any(
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
fn probe_webgpu_ep_available() -> bool {
    let result =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match Session::builder() {
            Ok(builder) => {
                let wgpu = if cfg!(target_os = "linux") {
                    ort::ep::WebGPU::default()
                        .with_dawn_backend_type(ort::ep::webgpu::DawnBackendType::Vulkan)
                        .build()
                } else {
                    ort::ep::WebGPU::default().build()
                };
                match builder.with_execution_providers([wgpu]) {
                    Ok(_) => true,
                    Err(e) => {
                        log::debug!("ort_session: probe_webgpu_ep — NOT available: {e}");
                        false
                    }
                }
            }
            Err(e) => {
                log::error!("ort_session: probe_webgpu_ep — session builder failed: {e}");
                false
            }
        }));

    match result {
        Ok(available) => available,
        Err(panic) => {
            let msg = panic.downcast_ref::<&str>().copied().unwrap_or("unknown");
            log::error!("ort_session: probe_webgpu_ep — PANICKED: {msg}");
            log_vulkan_diagnostics();
            false
        }
    }
}

/// Quick check: try registering the CoreML EP on a temporary session builder.
/// Returns true if CoreML EP is available in the loaded ORT binary.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn probe_coreml_ep_available() -> bool {
    let result =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match Session::builder() {
            Ok(builder) => {
                let ep = build_coreml_ep(OrtSessionRole::Vocoder).build();
                match builder.with_execution_providers([ep]) {
                    Ok(_) => true,
                    Err(e) => {
                        log::debug!("ort_session: probe_coreml_ep - NOT available: {e}");
                        false
                    }
                }
            }
            Err(e) => {
                log::error!("ort_session: probe_coreml_ep - session builder failed: {e}");
                false
            }
        }));

    match result {
        Ok(available) => available,
        Err(panic) => {
            let msg = panic.downcast_ref::<&str>().copied().unwrap_or("unknown");
            log::error!("ort_session: probe_coreml_ep - PANICKED: {msg}");
            false
        }
    }
}

/// Full GPU diagnostic: providers, device info.
///
/// Does NOT include a smoke test (that requires a model, handled by nsf_hifigan_onnx).
///
/// Both fields must be the values actually in effect, not defaults (`selected_ep` used to read
/// only the environment and `gpu_device_id` was hard-coded to `0`, which contradicted the session
/// really built on device 1).
pub fn diagnose_gpu() -> GpuDiagnostic {
    ensure_ort_backend();
    let available_providers = diagnose_available_providers();
    let selected_ep = ep_choice_for_role(OrtSessionRole::Vocoder);
    let gpu_device_id = effective_dml_device_id().unwrap_or(0);
    let ort_build_info = std::panic::catch_unwind(|| ort::info().to_string())
        .unwrap_or_else(|_| "ort::info() unavailable".to_string());

    GpuDiagnostic {
        available_providers,
        selected_ep,
        gpu_device_id,
        ort_build_info,
    }
}
