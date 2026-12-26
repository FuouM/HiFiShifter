//! FCPE ONNX pitch detection: supplies F0 for clip analysis in place of WORLD Harvest/DIO.
//! Availability queries are read-only; the app lifecycle prewarms explicitly and real analysis
//! loads the model on demand.

use crate::ort::init::ensure_ort_init;
use crate::ort::model_resolve;
use crate::ort::prewarm::PrewarmState;
use ort::session::Session;
use ort::value::Tensor;
use ort::value::TensorElementType;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::fcpe_dsp::{
    build_mel_from_waveform, decode_model_output_to_f0_hz, env_fcpe_sr, fit_f0_to_frames,
    target_frame_count, FCPE_MELS,
};
pub use crate::fcpe_dsp::{FCPE_F0_MAX_HZ, FCPE_F0_MIN_HZ};

mod session_pool;

pub use session_pool::{scope_session_pool, FcpeSessionPoolScope};
use session_pool::{SessionLease, POOL};

/// Bounded wait for the global build lease, so a hung build cannot block the analysis forever.
const BUILD_LOCK_WAIT: Duration = Duration::from_secs(20);

/// An EP change during a build discards the stale result; give up after this many rebuilds.
const BUILD_ATTEMPTS: usize = 3;

static PREWARM: PrewarmState = PrewarmState::new();

fn debug_enabled() -> bool {
    crate::log_policy::probes_enabled()
}

fn default_model_guess() -> Option<PathBuf> {
    let model_in = |dir: PathBuf| Some(dir.join("fcpe.onnx")).filter(|p| p.is_file());
    model_resolve::dev_tree_model_dirs("fcpe")
        .find_map(model_in)
        .or_else(|| {
            let root_model = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join("..")
                .join("fcpe.onnx");
            root_model.is_file().then_some(root_model)
        })
        .or_else(|| model_resolve::exe_model_dir("fcpe").and_then(model_in))
}

fn resolve_model_path() -> Result<PathBuf, String> {
    if let Some(onnx) = crate::env_config::fcpe_onnx() {
        return Ok(onnx);
    }

    if let Some(onnx) = crate::fcpe_onnx_path().map(|p| p.to_path_buf()) {
        return Ok(onnx);
    }

    if let Some(dir) = crate::env_config::fcpe_model_dir() {
        let p = dir.join("fcpe.onnx");
        if p.is_file() {
            return Ok(p);
        }
    }

    default_model_guess().ok_or_else(|| {
        format!(
            "FCPE ONNX model not found. Set {} or {}.",
            crate::env_config::FCPE_ONNX_ENV,
            crate::env_config::FCPE_MODEL_DIR_ENV
        )
    })
}

fn build_session_with_ep(onnx_path: &Path) -> Result<Session, String> {
    let (session, _ep) = crate::vocoder_ort_session::build_ort_session(
        onnx_path,
        crate::vocoder_ort_session::OrtSessionRole::PitchDetector,
    )?;
    Ok(session)
}

/// Builds one session under the global single-flight build lease (DirectML forbids concurrent
/// builds, and a build beside another session's first inference), with the EP generation it was
/// built for.
fn build_new_session(
) -> Result<(Arc<Mutex<Session>>, u64), crate::vocoder_ort_session::SessionBuildError> {
    let _build_flight = crate::vocoder_ort_session::acquire_session_build_lock(BUILD_LOCK_WAIT)?;
    for _ in 0..BUILD_ATTEMPTS {
        let generation = crate::vocoder_ort_session::ep_settings_generation();
        ensure_ort_init()?;
        let session = build_session_with_ep(&resolve_model_path()?)?;
        if crate::vocoder_ort_session::ep_settings_generation() == generation {
            return Ok((Arc::new(Mutex::new(session)), generation));
        }
        log::warn!(
            "[fcpe] inference device changed during session build — rebuilding with the new EP"
        );
    }
    Err("inference device kept changing during session build".into())
}

/// Ensures at least one session exists (prewarm).
fn ensure_session() -> Result<(), crate::vocoder_ort_session::SessionBuildError> {
    SessionLease::acquire(build_new_session).map(drop)
}

/// Drop the shared session to release GPU/CPU memory. Called on app exit.
pub fn drop_shared_session() {
    POOL.clear();
    log::info!("[fcpe] shared session dropped");
}

/// Reset the shared session so the next inference rebuilds it with the
/// current EP choice (e.g. after user switches from WebGPU to DirectML).
pub fn update_ort_ep(_choice: &str, _device_id: Option<i32>) {
    crate::vocoder_ort_session::set_runtime_ep_override(Some(_choice.to_string()));
    crate::vocoder_ort_session::set_runtime_dml_device_id(_device_id);
    POOL.clear();
    // Async prewarm: rebuild the session in the background with the new EP right away, moving the
    // seconds-long build off the pitch-analysis hot path. A test process must not leave stray
    // build threads (see `async_session_prewarm_enabled`).
    if !crate::vocoder_ort_session::async_session_prewarm_enabled() {
        return;
    }
    std::thread::Builder::new()
        .name("ort-session-prewarm-fcpe".into())
        .spawn(|| {
            if let Err(e) = ensure_session() {
                log::warn!("[fcpe] session pre-warm failed: {e}");
            }
        })
        .ok();
}

/// Idempotently starts one background session prewarm (never blocks the calling thread). Called
/// explicitly by the app startup flow; `is_available()` only reads the result and starts no
/// prewarm. Session construction can take seconds (the first GPU-EP inference is especially
/// slow) and must never happen on the UI thread / frontend init commands / the engine worker /
/// snapshot building, where it would block frontend init and all IPC.
pub fn ensure_background_prewarm() {
    if !PREWARM.try_start() {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("ort-prewarm-fcpe".to_string())
        .spawn(|| {
            // Prewarm must be silent too: "build session + first-inference smoke test" is the same
            // kind of load as the benchmark, and it runs automatically at startup (the reported
            // "noise at startup").
            let _busy = crate::diagnostics_busy::enter("prewarm-fcpe");
            let _budget = crate::vocoder_ort_session::DiagnosticBudget::enter(2);
            let res = ensure_session();
            // Not getting a lease is not a verdict (see `prewarm_verdict`): a diagnostic run holds
            // the build lease throughout and prewarm may time out waiting on it. That neither means
            // the model is broken nor should be cached as "unavailable" (the render chain would
            // skip everything until restart).
            PREWARM.finish(crate::vocoder_ort_session::prewarm_verdict(res));
        });
}

/// Non-blocking availability query: never builds a session (building is left to background
/// prewarm / the explicit load path). Before prewarm completes it returns true (optimistic):
/// callers skip processor/separation/analysis paths on false, so optimism is the safe side, and
/// a real failure shows up on first real use or at prewarm completion and is cached.
pub fn is_available() -> bool {
    // Stay read-only: the host lifecycle starts prewarm explicitly and real analysis still loads
    // on demand, so a query must not create a background thread.
    match PREWARM.confirmed_unavailable() {
        Some(e) => {
            if debug_enabled() && PREWARM.first_unavailable_report() {
                log::warn!("fcpe_onnx: unavailable: {e}");
            }
            false
        }
        None => true,
    }
}

fn tensor_rank_from_outlet(outlet: &ort::value::Outlet) -> usize {
    outlet.dtype().tensor_shape().map(|s| s.len()).unwrap_or(0)
}

fn build_waveform_tensor_for_rank(rank: usize, waveform: Vec<f32>) -> Result<Tensor<f32>, String> {
    match rank {
        1 => Tensor::from_array(([waveform.len()], waveform.into_boxed_slice()))
            .map_err(|e| format!("build FCPE input [T] failed: {e}")),
        2 => Tensor::from_array(([1usize, waveform.len()], waveform.into_boxed_slice()))
            .map_err(|e| format!("build FCPE input [1,T] failed: {e}")),
        _ => Tensor::from_array((
            [1usize, 1usize, waveform.len()],
            waveform.into_boxed_slice(),
        ))
        .map_err(|e| format!("build FCPE input [1,1,T] failed: {e}")),
    }
}

/// Snapshot of the FCPE model's I/O metadata.
struct FcpeModelIo {
    /// (name, tensor rank, element type) of each input slot.
    input_meta: Vec<(String, usize, Option<TensorElementType>)>,
    /// Declared shape of the first input (the mel input uses it to decide which axis holds M=128).
    mel_shape: Vec<i64>,
    /// Human-readable I/O summary for error messages and debug logs.
    io_summary: String,
}

/// Named scalar side input of a two-input model (sr or a placeholder config).
enum FcpeScalarInput {
    Int64(Tensor<i64>),
    Int32(Tensor<i32>),
    Aux(Tensor<f32>),
}

/// FCPE inputs that are fully built and waiting for inference.
enum PreparedFcpeInput {
    Single {
        name: String,
        tensor: Tensor<f32>,
        /// Branch tag for the "FCPE run failed (...)" error message.
        label: &'static str,
    },
    WithSecond {
        name: String,
        tensor: Tensor<f32>,
        second_name: String,
        second: FcpeScalarInput,
        label: &'static str,
    },
}

/// Reads the FCPE model's I/O metadata (fixed once the session object is initialized). It is a
/// separate pass so the CPU-heavy mel STFT and input tensor construction happen **outside the
/// shared session lock**; the old implementation ran the whole STFT inside the lock and analysis
/// threads queued on pure CPU work unrelated to ORT.
fn read_fcpe_model_io(session: &Session) -> FcpeModelIo {
    let input_meta: Vec<(String, usize, Option<TensorElementType>)> = session
        .inputs()
        .iter()
        .map(|o| {
            (
                o.name().to_string(),
                tensor_rank_from_outlet(o),
                o.dtype().tensor_type(),
            )
        })
        .collect();

    let mel_shape: Vec<i64> = session
        .inputs()
        .first()
        .and_then(|o| o.dtype().tensor_shape())
        .map(|s| s.iter().copied().collect())
        .unwrap_or_else(|| vec![-1, -1, 128]);

    let io_summary = {
        let ins: Vec<String> = session
            .inputs()
            .iter()
            .map(|o| {
                let ty = o
                    .dtype()
                    .tensor_type()
                    .map(|t| format!("{t:?}"))
                    .unwrap_or_else(|| "unknown".to_string());
                let shape = o
                    .dtype()
                    .tensor_shape()
                    .map(|s| format!("{:?}", &**s))
                    .unwrap_or_else(|| "[]".to_string());
                format!("{}:{ty}:{shape}", o.name())
            })
            .collect();
        let outs: Vec<String> = session
            .outputs()
            .iter()
            .map(|o| {
                let ty = o
                    .dtype()
                    .tensor_type()
                    .map(|t| format!("{t:?}"))
                    .unwrap_or_else(|| "unknown".to_string());
                let shape = o
                    .dtype()
                    .tensor_shape()
                    .map(|s| format!("{:?}", &**s))
                    .unwrap_or_else(|| "[]".to_string());
                format!("{}:{ty}:{shape}", o.name())
            })
            .collect();
        format!("inputs=[{}], outputs=[{}]", ins.join(", "), outs.join(", "))
    };

    if debug_enabled() {
        log::info!("fcpe_onnx: model io = {io_summary}");
    }

    FcpeModelIo {
        input_meta,
        mel_shape,
        io_summary,
    }
}

/// Builds all input tensors from the model metadata (mel STFT / waveform copy / scalar side
/// inputs). Pure CPU work that does not touch the ORT session: callers must run it outside the
/// shared session lock. Error messages are verbatim identical to the old implementation (with
/// io_summary and branch tag), so tests and log matching are unaffected.
fn prepare_fcpe_input(
    io: &FcpeModelIo,
    waveform: &[f32],
    sample_rate: u32,
) -> Result<PreparedFcpeInput, String> {
    let input_meta = &io.input_meta;
    if input_meta.is_empty() {
        return Err("FCPE model has no inputs".to_string());
    }

    // Produce the mel directly in the model's expected axis order, saving a whole-block
    // transpose copy.
    let build_mel = || -> Result<Tensor<f32>, String> {
        let mel_axis = io.mel_shape.iter().position(|&d| d == 128).unwrap_or(2);
        let n_mels = FCPE_MELS;
        let time_major = mel_axis == 2;
        let (mel, t) = build_mel_from_waveform(waveform, sample_rate, n_mels, time_major)
            .map_err(|e| format!("{e}; {}", io.io_summary))?;
        if time_major {
            Tensor::from_array(([1usize, t, n_mels], mel.into_boxed_slice()))
                .map_err(|e| format!("build FCPE mel tensor [B,T,M] failed: {e}"))
        } else {
            Tensor::from_array(([1usize, n_mels, t], mel.into_boxed_slice()))
                .map_err(|e| format!("build FCPE mel tensor [B,M,T] failed: {e}"))
        }
    };

    if input_meta.len() == 1 {
        let (first_name, rank, _) = &input_meta[0];
        if first_name.eq_ignore_ascii_case("mel") && *rank == 3 {
            let tensor = build_mel()?;
            return Ok(PreparedFcpeInput::Single {
                name: first_name.clone(),
                tensor,
                label: "mel-input",
            });
        }
        let tensor = build_waveform_tensor_for_rank(*rank, waveform.to_vec())?;
        return Ok(PreparedFcpeInput::Single {
            name: first_name.clone(),
            tensor,
            label: "single-input",
        });
    }

    if input_meta.len() == 2 {
        let (first_name, first_rank, _) = &input_meta[0];
        let (second_name, _, second_ty) = &input_meta[1];

        if first_name.eq_ignore_ascii_case("mel") && *first_rank == 3 {
            let tensor = build_mel()?;
            let (second, label) = match second_ty {
                Some(TensorElementType::Int64) => (
                    FcpeScalarInput::Int64(
                        Tensor::from_array(((), vec![env_fcpe_sr() as i64]))
                            .map_err(|e| format!("build FCPE sr(int64) failed: {e}"))?,
                    ),
                    "mel+sr:int64",
                ),
                Some(TensorElementType::Int32) => (
                    FcpeScalarInput::Int32(
                        Tensor::from_array(((), vec![env_fcpe_sr() as i32]))
                            .map_err(|e| format!("build FCPE sr(int32) failed: {e}"))?,
                    ),
                    "mel+sr:int32",
                ),
                _ => (
                    FcpeScalarInput::Aux(
                        Tensor::from_array(((), vec![0.0f32]))
                            .map_err(|e| format!("build FCPE aux(float32) failed: {e}"))?,
                    ),
                    "mel+aux",
                ),
            };
            return Ok(PreparedFcpeInput::WithSecond {
                name: first_name.clone(),
                tensor,
                second_name: second_name.clone(),
                second,
                label,
            });
        }

        let tensor = build_waveform_tensor_for_rank(*first_rank, waveform.to_vec())?;
        // Common FCPE exports use (audio, sr) where sr is int scalar/tensor.
        let (second, label) = match second_ty {
            Some(TensorElementType::Int64) => (
                FcpeScalarInput::Int64(
                    Tensor::from_array(((), vec![sample_rate as i64]))
                        .map_err(|e| format!("build FCPE sr(int64) failed: {e}"))?,
                ),
                "audio+sr:int64",
            ),
            Some(TensorElementType::Int32) => (
                FcpeScalarInput::Int32(
                    Tensor::from_array(((), vec![sample_rate as i32]))
                        .map_err(|e| format!("build FCPE sr(int32) failed: {e}"))?,
                ),
                "audio+sr:int32",
            ),
            _ => (
                FcpeScalarInput::Aux(
                    Tensor::from_array(((), vec![0.0f32]))
                        .map_err(|e| format!("build FCPE aux(float32) failed: {e}"))?,
                ),
                "audio+aux",
            ),
        };
        return Ok(PreparedFcpeInput::WithSecond {
            name: first_name.clone(),
            tensor,
            second_name: second_name.clone(),
            second,
            label,
        });
    }

    Err(format!(
        "Unsupported FCPE input arity: {} (expected 1 or 2); {}",
        input_meta.len(),
        io.io_summary
    ))
}

/// Runs inference on already-built inputs under the lock (the only in-lock work is `session.run`).
fn run_prepared_fcpe_input(
    session: &mut Session,
    prepared: PreparedFcpeInput,
    io_summary: &str,
) -> Result<Vec<f64>, String> {
    let outputs = match prepared {
        PreparedFcpeInput::Single {
            name,
            tensor,
            label,
        } => session
            .run(ort::inputs![name.as_str() => tensor])
            .map_err(|e| format!("FCPE run failed ({label}): {e}; {io_summary}"))?,
        PreparedFcpeInput::WithSecond {
            name,
            tensor,
            second_name,
            second,
            label,
        } => match second {
            FcpeScalarInput::Int64(sr) => session
                .run(ort::inputs![name.as_str() => tensor, second_name.as_str() => sr])
                .map_err(|e| format!("FCPE run failed ({label}): {e}; {io_summary}"))?,
            FcpeScalarInput::Int32(sr) => session
                .run(ort::inputs![name.as_str() => tensor, second_name.as_str() => sr])
                .map_err(|e| format!("FCPE run failed ({label}): {e}; {io_summary}"))?,
            FcpeScalarInput::Aux(aux) => session
                .run(ort::inputs![name.as_str() => tensor, second_name.as_str() => aux])
                .map_err(|e| format!("FCPE run failed ({label}): {e}; {io_summary}"))?,
        },
    };

    let first_out = outputs
        .into_iter()
        .next()
        .ok_or_else(|| "FCPE returned no outputs".to_string())?;
    let (shape, data) = first_out
        .1
        .try_extract_tensor::<f32>()
        .map_err(|e| format!("extract FCPE output failed: {e}"))?;
    Ok(decode_model_output_to_f0_hz(shape, data))
}

/// F0 inference (mono f32 input). The analysis pipeline already holds mono material as f32 (the
/// FCPE channel input is f32 too), so this is the preferred entry: it avoids converting the whole
/// material to f64 and back just for the call.
pub fn infer_f0_hz_f32(
    mono: &[f32],
    sample_rate: u32,
    frame_period_ms: f64,
    f0_floor: f64,
    f0_ceil: f64,
) -> Result<Vec<f64>, String> {
    if mono.is_empty() {
        return Ok(Vec::new());
    }

    let target_frames = target_frame_count(mono.len(), sample_rate, frame_period_ms);

    let lease = SessionLease::acquire(build_new_session)?;
    let shared = lease.session();

    // Stage 1 (brief lock): read the model I/O metadata. It is fixed once the session object is
    // initialized, and stays identical for one model file even if the session is rebuilt.
    let io = {
        let session = shared
            .lock()
            .map_err(|e| format!("FCPE session lock poisoned: {e}"))?;
        read_fcpe_model_io(&session)
    };

    // Stage 2 (unlocked): build the input tensors. The mel STFT is pure CPU work unrelated to
    // ORT; inside the shared session lock it would queue every analysis thread (the old behavior).
    let prepared = prepare_fcpe_input(&io, mono, sample_rate)?;

    // Stage 3 (locked): inference; only session.run itself stays inside the lock.
    let mut session = shared
        .lock()
        .map_err(|e| format!("FCPE session lock poisoned: {e}"))?;

    let output_values = run_prepared_fcpe_input(&mut session, prepared, &io.io_summary)?;
    Ok(fit_f0_to_frames(
        &output_values,
        target_frames,
        f0_floor,
        f0_ceil,
    ))
}

#[cfg(test)]
mod tests;
