//! Vocoder benchmark and smoke run across CPU, GPU and DirectML execution providers.
//!
//! Design notes: docs/backend/hifishifter-kernel/nsf_hifigan_onnx/benchmark.md

use super::model_paths::{read_config, resolve_model_paths};
use crate::ort::init::ensure_ort_init_logged;
use ort::session::Session;
use ort::value::Tensor;
use std::path::Path;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BenchmarkResults {
    pub cpu_median_ms: f64,
    /// Real-time factor: see [real_time_factor].
    pub cpu_rt_factor: f64,
    pub gpu_median_ms: Option<f64>,
    pub gpu_rt_factor: Option<f64>,
    pub dml_median_ms: Option<f64>,
    pub dml_rt_factor: Option<f64>,
    /// Concrete reason when DirectML produced no number (`None` = measured or not tried), so a
    /// failed DirectML branch is no longer silent.
    pub dml_error: Option<String>,
    pub benchmark_samples: usize,
    /// True when WebGPU EP was available for the GPU benchmark.
    pub gpu_available: bool,
    /// Display name of the GPU backend used by the benchmark ("CoreML" on
    /// macOS ARM64, "WebGPU" on Linux x86_64).
    pub gpu_backend_name: String,
    /// Detailed error message when the GPU benchmark could not be completed
    /// (None when the GPU benchmark succeeded or was not attempted).
    pub gpu_error: Option<String>,
    /// True when the ORT build **exposes** the DirectML provider.
    ///
    /// This is a capability, not a result: `DmlExecutionProvider` in the DLL does not mean it
    /// runs. Success is expressed by `dml_median_ms` (a number) and `dml_error` (why none).
    pub dml_available: bool,
    /// Device index DirectML really used (`0` = unknown, e.g. non-Windows). Not hard-coded 0: the
    /// device comes from settings/auto-detect (`resolve_dml_device_id`).
    pub gpu_device_id: i32,
    /// Execution providers available in the ONNX Runtime DLL.
    pub available_providers: Vec<String>,
    /// ORT build info string.
    pub ort_build_info: String,
    /// All GPUs discovered via NVML (name, memory, device ID).
    pub gpu_devices: Vec<crate::gpu_info::GpuDeviceInfo>,
    /// All DirectML-compatible GPU adapters discovered via DXGI.
    pub dml_adapters: Vec<crate::dml_adapters::DmlAdapterInfo>,
}

/// Build input tensors for a session using its declared metadata, filling
/// dynamic dimensions with the benchmark's frame count (batch=1).
fn build_benchmark_inputs(
    session: &Session,
    frames: usize,
) -> Result<Vec<(String, ort::value::Value)>, String> {
    use ort::value::{Tensor, ValueType};
    let mut pairs = Vec::new();
    for input in session.inputs() {
        let (ty, shape) = match input.dtype() {
            ValueType::Tensor { ty, shape, .. } => (ty, shape),
            _ => continue,
        };
        if *ty != ort::value::TensorElementType::Float32 {
            continue;
        }
        let test_shape: Vec<usize> = shape
            .iter()
            .enumerate()
            .map(|(i, &d)| {
                if d > 0 {
                    d as usize
                } else if i == 0 {
                    1
                } else {
                    frames
                }
            })
            .collect();
        let total: usize = test_shape.iter().product::<usize>().max(1);
        // Non-zero f0 keeps the model's f0 differential (Pad data) valid.
        let fill = if input.name() == "f0" {
            440.0f32
        } else {
            0.0f32
        };
        let data: Vec<f32> = vec![fill; total];
        let tensor = Tensor::from_array((test_shape, data.into_boxed_slice()))
            .map_err(|e| format!("build benchmark tensor '{}' failed: {e}", input.name()))?;
        pairs.push((input.name().to_string(), tensor.into()));
    }
    if pairs.is_empty() {
        return Err("benchmark: no f32 tensor inputs found".to_string());
    }
    Ok(pairs)
}

/// Run one session inference on a helper thread with a timeout so a hung GPU
/// backend can never freeze the benchmark.  Returns Ok(Some(ms)) on success,
/// Ok(None) on timeout, Err on inference failure.
fn timed_session_run(
    session: &Arc<Mutex<Session>>,
    input_pairs: Vec<(String, ort::value::Value)>,
    timeout: std::time::Duration,
) -> Result<Option<f64>, String> {
    let (tx, rx) = std::sync::mpsc::channel();
    let sess = Arc::clone(session);
    std::thread::spawn(move || {
        let t0 = std::time::Instant::now();
        let result = sess
            .lock()
            .map_err(|e| e.to_string())
            .and_then(|mut guard| {
                guard
                    .run(input_pairs)
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            });
        let _ = tx.send((t0.elapsed(), result));
    });
    match rx.recv_timeout(timeout) {
        Ok((elapsed, Ok(()))) => Ok(Some(elapsed.as_secs_f64() * 1000.0)),
        Ok((_, Err(e))) => Err(e),
        Err(_) => Ok(None),
    }
}

/// Mel frames fed to the model by the built-in benchmark.
///
/// Sessions keep the model's dynamic `time` axis on every platform, so a
/// single budget works everywhere.  1024 frames (~11.9 s of audio at hop 512
/// / 44.1 kHz) keeps one CPU run under a second while still being large
/// enough to amortise GPU dispatch overhead.
const BENCHMARK_FRAMES: usize = 1024;

/// RTF = inference time / audio duration: smaller is faster, below 1 is faster than real time.
pub(super) fn real_time_factor(median_ms: f64, audio_sec: f64) -> f64 {
    (median_ms / 1000.0) / audio_sec
}

/// The GPU execution providers the benchmark should try, in priority order.
///
/// This is deliberately not derived from `diagnose_available_providers()`
/// alone: that helper only reports whether an EP *registers*, and the macOS
/// WebGPU EP registers fine yet fails every inference.  Ordering matters too
/// — on Apple Silicon CoreML is the primary GPU path and must be tried before
/// Dawn/Metal.  Windows is excluded because DirectML is benchmarked
/// separately (see the `dml_*` result fields).
fn gpu_ep_candidates() -> Vec<&'static str> {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    return vec!["coreml", "webgpu"];
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    return vec!["webgpu"];
    #[cfg(not(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    )))]
    return vec![];
}

/// True when ORT's runtime probe reported `provider` as usable.
fn provider_probed_available(available_providers: &[String], provider: &str) -> bool {
    match provider {
        "coreml" => available_providers
            .iter()
            .any(|p| p == "CoreMLExecutionProvider"),
        "webgpu" => available_providers
            .iter()
            .any(|p| p == "WebGpuExecutionProvider"),
        _ => false,
    }
}

/// Runs 1 warm-up plus `runs` timed inferences on a built session, returning `(per-run times,
/// median)`. Each inference has a timeout on a helper thread (a hung EP must not freeze the
/// benchmark or the host), and input tensors are rebuilt every round.
fn time_session_runs(
    session: &Arc<Mutex<Session>>,
    frames: usize,
    runs: usize,
    timeout: std::time::Duration,
    // Called before every round: long diagnostics prove "still working" with it (see
    // DiagnosticRun).
    heartbeat: &dyn Fn(),
) -> Result<(Vec<f64>, f64), String> {
    let inputs =
        |session: &Arc<Mutex<Session>>| -> Result<Vec<(String, ort::value::Value)>, String> {
            let guard = session.lock().map_err(|e| e.to_string())?;
            build_benchmark_inputs(&guard, frames)
        };

    // Warm-up: the first inference includes shader/graph compilation and must not be timed. It
    // needs a heartbeat too: it is the longest gap between heartbeats (up to one round timeout),
    // and missing it would tell others "this holder is stuck".
    heartbeat();
    match timed_session_run(session, inputs(session)?, timeout) {
        Ok(Some(_)) => {}
        Ok(None) => return Err(format!("warmup inference timed out after {timeout:?}")),
        Err(e) => return Err(format!("warmup inference failed: {e}")),
    }

    let mut times = Vec::with_capacity(runs);
    for _ in 0..runs {
        heartbeat();
        match timed_session_run(session, inputs(session)?, timeout) {
            Ok(Some(ms)) => times.push(ms),
            Ok(None) => return Err(format!("inference timed out after {timeout:?}")),
            Err(e) => return Err(format!("inference failed: {e}")),
        }
    }
    if times.len() < 2 {
        return Err("did not complete any timed run".to_string());
    }
    times.sort_by(|a, b| a.total_cmp(b));
    let median = times[times.len() / 2];
    Ok((times, median))
}

/// Benchmark a single GPU execution provider for the vocoder.
///
/// Returns `(median_ms, rt_factor, ep_name)` when the EP both registered and
/// completed every timed run, otherwise a human-readable reason why it could
/// not be measured.  A hung CoreML EP is disabled process-wide so it cannot
/// stall a later render.
fn benchmark_gpu_ep(
    onnx_path: &Path,
    frames: usize,
    audio_sec: f64,
    runs: usize,
    gpu_ep_choice: &str,
    run: &crate::vocoder_ort_session::DiagnosticRun,
) -> Result<(f64, f64, String), String> {
    // The EP is passed as a parameter: the old code changed the process-wide override, which
    // advanced the EP generation and made a session being built by the renderer stale (see
    // `build_ort_session_with_ep`).
    let gpu_session_res = crate::vocoder_ort_session::build_ort_session_with_ep(
        onnx_path,
        crate::vocoder_ort_session::OrtSessionRole::Vocoder,
        Some(gpu_ep_choice),
    );

    let (gpu_session, ep) = gpu_session_res.map_err(|e| {
        log::error!("[benchmark] GPU session creation FAILED for '{gpu_ep_choice}': {e}");
        e
    })?;

    if ep != gpu_ep_choice {
        return Err(format!(
            "GPU session creation fell back to CPU (requested {gpu_ep_choice}, got {ep}). \
             Check the application log for the detailed error."
        ));
    }

    log::warn!("[benchmark] GPU session created: ep={ep}");
    let gpu_session = Arc::new(Mutex::new(gpu_session));
    let timeout = std::time::Duration::from_secs(120);

    let (times, median) =
        time_session_runs(&gpu_session, frames, runs, timeout, &|| run.heartbeat()).map_err(
            |e| {
                let msg = format!("{ep} {e}");
                log::warn!("[benchmark] WARNING: {msg}");
                if ep == "coreml" && e.contains("timed out") {
                    crate::vocoder_ort_session::disable_coreml("benchmark inference timed out");
                }
                msg
            },
        )?;

    let rtf = real_time_factor(median, audio_sec);
    log::warn!("[benchmark] GPU({ep}): median={median:.1}ms rtf={rtf:.4} runs={times:?}");
    Ok((median, rtf, ep))
}

/// Mobile "benchmark": answers only whether the vocoder can build a session and infer. Android
/// / iOS expose a single execution provider (CPU), so the full benchmark's decision space is
/// empty; one short run (default 128 frames, about 1.5 s of audio, 1 round) proves the model
/// really infers on this machine.
///
/// @param frames frame count (default 128 = `BENCHMARK_FRAMES / 8`).
/// @param runs   inference rounds (default 1).
/// @returns duration of the short run in milliseconds; a readable reason on failure.
pub fn run_benchmark_smoke(frames: usize, runs: usize) -> Result<u128, String> {
    let _busy = crate::diagnostics_busy::enter("benchmark-smoke");
    // Same thread budget as the full benchmark: diagnostics must not starve the realtime audio
    // thread.
    let _budget = crate::vocoder_ort_session::DiagnosticBudget::enter(2);
    let run = crate::vocoder_ort_session::begin_diagnostic_run("benchmark-smoke")?;
    ensure_ort_init_logged()?;
    let (onnx_path, cfg_path) = resolve_model_paths()?;
    let cfg = read_config(&cfg_path)?;
    let frames = frames.max(16);
    let (mut session, _) = crate::vocoder_ort_session::build_ort_session_with_ep(
        &onnx_path,
        crate::vocoder_ort_session::OrtSessionRole::Vocoder,
        Some("cpu"),
    )?;
    let mel = vec![0.0f32; cfg.num_mels * frames];
    let f0 = vec![440.0f32; frames];
    let started = std::time::Instant::now();
    for _ in 0..runs.max(1) {
        run.heartbeat();
        let mt = Tensor::from_array(([1, cfg.num_mels, frames], mel.clone().into_boxed_slice()))
            .map_err(|error| format!("smoke tensor build failed: {error}"))?;
        let ft = Tensor::from_array(([1, frames], f0.clone().into_boxed_slice()))
            .map_err(|error| format!("smoke tensor build failed: {error}"))?;
        session
            .run(ort::inputs![mt, ft])
            .map_err(|error| format!("smoke inference failed: {error}"))?;
    }
    let elapsed = started.elapsed().as_millis();
    log::info!(
        "[benchmark] smoke ok frames={frames} runs={} elapsed={elapsed}ms",
        runs.max(1)
    );
    Ok(elapsed)
}

pub fn run_benchmark() -> Result<BenchmarkResults, String> {
    // Mute here already (see `hifishifter_kernel::diagnostics_busy`): the realtime path has no
    // time-slice guarantee during diagnostics, so mute without stopping the clock. The guard
    // lives in the function body, so any early return / `?` releases it.
    let _busy = crate::diagnostics_busy::enter("benchmark");
    // Thread budget capped at 2: the render-level budget (cores/2) would starve the audio thread.
    let _budget = crate::vocoder_ort_session::DiagnosticBudget::enter(2);
    // Hold the build lease throughout: this test builds CPU / GPU candidate / DirectML sessions
    // and runs 5 real rounds on each, and concurrently building DML sessions or building while
    // another session infers hangs at the driver level. Heartbeats advance per round, so a
    // legitimate 31-134 s run is not preempted as stuck.
    let run = crate::vocoder_ort_session::begin_diagnostic_run("benchmark")?;
    ensure_ort_init_logged()?;
    let (onnx_path, cfg_path) = resolve_model_paths()?;
    let cfg = read_config(&cfg_path)?;

    // Sessions keep the model's dynamic `time` axis on every platform, so the
    // benchmark is free to pick a single frame budget for all of them.  1024
    // frames (~11.9 s of audio at hop 512 / 44.1 kHz) keeps one run well under
    // a second on CPU while staying large enough to amortise GPU dispatch.
    let frames = BENCHMARK_FRAMES;
    let audio_sec = (frames as f64) * (cfg.hop_size as f64) / (cfg.sampling_rate as f64);
    let runs = 5;

    // Collect diagnostic info before benchmark
    let available_providers = crate::vocoder_ort_session::diagnose_available_providers();
    let gpu_device_id = crate::vocoder_ort_session::diagnose_gpu().gpu_device_id;
    let ort_build_info = std::panic::catch_unwind(|| ort::info().to_string())
        .unwrap_or_else(|_| "ort::info() unavailable".to_string());
    // A GPU EP counts as available only when this platform has a candidate
    // for it AND ORT's runtime probe reported it.  Deriving this from
    // `available_providers` alone was wrong: the list is platform-agnostic, so
    // a machine with working CoreML but a failing WebGPU probe used to skip
    // the GPU benchmark entirely.
    let gpu_candidates = gpu_ep_candidates();
    let gpu_available = gpu_candidates
        .iter()
        .any(|ep| provider_probed_available(&available_providers, ep));
    let gpu_devices = crate::gpu_info::enumerate_gpus().devices;
    let dml_adapters = crate::dml_adapters::enumerate_dml_adapters().adapters;
    let cpu_cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(0);

    // Keep only a one-line summary: the full environment detail already lives structured in the
    // diagnostic bundle's benchmark.json; logging it line by line used to push the startup scene
    // out of rotated logs.
    log::info!(
        "[benchmark] model={} frames={frames} runs={runs} cpu_cores={cpu_cores} ort={ort_build_info} providers={available_providers:?}",
        onnx_path
            .file_name()
            .map(|n| n.to_string_lossy())
            .unwrap_or_default()
    );

    // 1. Benchmark CPU
    let mut cpu_times = Vec::new();
    let t_cpu_total = std::time::Instant::now();
    {
        let t_session = std::time::Instant::now();
        // The EP is a parameter: no process-wide change, see `build_ort_session_with_ep`.
        let (mut cpu_session, _) = crate::vocoder_ort_session::build_ort_session_with_ep(
            &onnx_path,
            crate::vocoder_ort_session::OrtSessionRole::Vocoder,
            Some("cpu"),
        )?;
        log::debug!(
            "[benchmark] $2 session created in {}ms",
            t_session.elapsed().as_millis()
        );

        // Warmup
        let mel = vec![0.0f32; cfg.num_mels * frames];
        let f0 = vec![440.0f32; frames];
        let mt = Tensor::from_array(([1, cfg.num_mels, frames], mel.clone().into_boxed_slice()))
            .map_err(|error| format!("benchmark tensor build failed: {error}"))?;
        let ft = Tensor::from_array(([1, frames], f0.clone().into_boxed_slice()))
            .map_err(|error| format!("benchmark tensor build failed: {error}"))?;
        cpu_session
            .run(ort::inputs![mt, ft])
            .map_err(|error| format!("benchmark CPU warmup failed: {error}"))?;

        for _ in 0..runs {
            run.heartbeat();
            let mt =
                Tensor::from_array(([1, cfg.num_mels, frames], mel.clone().into_boxed_slice()))
                    .map_err(|error| format!("benchmark tensor build failed: {error}"))?;
            let ft = Tensor::from_array(([1, frames], f0.clone().into_boxed_slice()))
                .map_err(|error| format!("benchmark tensor build failed: {error}"))?;
            let t = std::time::Instant::now();
            cpu_session
                .run(ort::inputs![mt, ft])
                .map_err(|error| format!("benchmark CPU run failed: {error}"))?;
            cpu_times.push(t.elapsed().as_secs_f64() * 1000.0);
        }
    }
    cpu_times.sort_by(|a, b| a.total_cmp(b));
    let cpu_median = cpu_times[cpu_times.len() / 2];
    let cpu_rt_factor = real_time_factor(cpu_median, audio_sec);
    log::debug!(
        "[benchmark] $2: total={}ms runs={:?} median={cpu_median:.1}ms rtf={cpu_rt_factor:.4}",
        t_cpu_total.elapsed().as_millis(),
        cpu_times
    );

    // 2. Benchmark GPU.  Candidates come from `gpu_ep_candidates()` so the
    // platform's primary GPU EP is tried first and a broken secondary EP
    // (macOS WebGPU registers but cannot infer) never masks a working one.
    let mut gpu_median = None;
    let mut gpu_rt_factor = None;
    let mut gpu_actually_working = false;
    let mut gpu_ep_name = String::new();
    let mut gpu_error: Option<String> = None;

    if gpu_available {
        for candidate in &gpu_candidates {
            match benchmark_gpu_ep(&onnx_path, frames, audio_sec, runs, candidate, &run) {
                Ok((median, rtf, ep)) => {
                    gpu_median = Some(median);
                    gpu_rt_factor = Some(rtf);
                    gpu_ep_name = ep;
                    gpu_actually_working = true;
                    gpu_error = None;
                    break;
                }
                Err(e) => {
                    log::error!("[benchmark] GPU candidate '{candidate}' unusable: {e}");
                    gpu_error = Some(e);
                }
            }
        }
    }

    // 3. Benchmark DirectML if the ORT build exposes the provider.
    //
    // Use the diagnostic entry rather than `build_ort_session_with_ep`: the latter respects the
    // process-wide DirectML disable bookkeeping, so after a first-inference timeout on the
    // integrated GPU the benchmark would silently get a CPU session and skip the whole branch
    // without a reason. A benchmark must be able to retry the device.
    let dml_available = available_providers.iter().any(|p| p.contains("Dml"));
    let mut dml_median = None;
    let mut dml_rt_factor = None;
    let mut dml_error: Option<String> = None;

    if dml_available {
        let dml_total = std::time::Instant::now();
        match crate::vocoder_ort_session::build_diagnostic_session(
            &onnx_path,
            crate::vocoder_ort_session::OrtSessionRole::Vocoder,
            "directml",
        ) {
            Ok(built) if built.ep != "directml" => {
                let msg = format!(
                    "DirectML session creation fell back to '{}' (requested directml) — see the log above for the EP error",
                    built.ep
                );
                log::error!("[benchmark] {msg}");
                dml_error = Some(msg);
            }
            Ok(built) => {
                let device = built.dml_device_id;
                let device_desc = match device {
                    Some(id) => format!("#{id}"),
                    None => "(auto)".to_string(),
                };
                log::debug!(
                    "[benchmark] $2 session created in {}ms (ep=directml, device={device_desc})",
                    dml_total.elapsed().as_millis()
                );
                let session = Arc::new(Mutex::new(built.session));
                let timeout = std::time::Duration::from_secs(120);
                match time_session_runs(&session, frames, runs, timeout, &|| run.heartbeat()) {
                    Ok((times, median)) => {
                        let rtf = real_time_factor(median, audio_sec);
                        dml_median = Some(median);
                        dml_rt_factor = Some(rtf);
                        // Measured to work: revoke this device's disable bookkeeping so renders can
                        // use it again without restarting the app.
                        crate::vocoder_ort_session::enable_directml(device);
                        log::debug!(
                            "[benchmark] $2(device={device_desc}): total={}ms runs={times:?} median={median:.1}ms rtf={rtf:.4}",
                            dml_total.elapsed().as_millis()
                        );
                    }
                    Err(e) => {
                        let msg = format!("DirectML on device {device_desc}: {e}");
                        log::error!("[benchmark] {msg}");
                        dml_error = Some(msg);
                    }
                }
            }
            Err(e) => {
                let msg = format!("DirectML session creation FAILED: {e}");
                log::error!("[benchmark] {msg}");
                dml_error = Some(msg);
            }
        }
    }

    // The conclusion is mid-level; details stay in benchmark.json.
    log::info!(
        "[benchmark] Providers: {:?} | GPU device_id: {} | GPU works: {} | DirectML provider present: {} | DirectML error: {:?}",
        available_providers,
        gpu_device_id,
        gpu_actually_working,
        dml_available,
        dml_error
    );

    let gpu_backend_name = match gpu_ep_name.as_str() {
        "coreml" => "CoreML",
        "webgpu" => "WebGPU",
        _ => {
            if cfg!(target_os = "macos") {
                "CoreML"
            } else {
                "WebGPU"
            }
        }
    }
    .to_string();

    Ok(BenchmarkResults {
        cpu_median_ms: cpu_median,
        cpu_rt_factor,
        gpu_median_ms: gpu_median,
        gpu_rt_factor,
        dml_median_ms: dml_median,
        dml_rt_factor,
        dml_error,
        benchmark_samples: runs,
        gpu_available,
        gpu_backend_name,
        gpu_error,
        dml_available,
        gpu_device_id,
        available_providers,
        ort_build_info,
        gpu_devices,
        dml_adapters,
    })
}
