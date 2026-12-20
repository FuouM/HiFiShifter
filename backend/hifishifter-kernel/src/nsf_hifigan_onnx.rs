//! Real NSF-HiFiGAN model, mel analysis and bounded neural chunking; HNSEP is still processed
//! whole by its own module.
//!
//! Design notes: docs/backend/hifishifter-kernel/nsf_hifigan_onnx.md

use crate::sync::MutexExt;
use ndarray::Array2;
use num_complex::Complex32;
use ort::session::Session;
use ort::value::Tensor;
use rustfft::Fft;
use rustfft::FftPlanner;
use serde::Deserialize;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

static ORT_INIT: OnceLock<Result<(), String>> = OnceLock::new();
static NEURAL_RUNS: AtomicU64 = AtomicU64::new(0);

#[derive(Debug)]
enum ModelRunError {
    Message(String),
    TimedOut,
}

fn run_session_once(
    session: &Arc<Mutex<Session>>,
    n_mels: usize,
    mel_buf: Vec<f32>,
    f0_buf: Vec<f32>,
    t: usize,
    timeout: std::time::Duration,
) -> Result<Vec<f32>, ModelRunError> {
    let sess = Arc::clone(session);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let result = (|| -> Result<Vec<f32>, String> {
            let mel_tensor = Tensor::from_array(([1usize, n_mels, t], mel_buf.into_boxed_slice()))
                .map_err(|e| format!("build mel tensor failed: {e}"))?;
            let f0_tensor = Tensor::from_array(([1usize, t], f0_buf.into_boxed_slice()))
                .map_err(|e| format!("build f0 tensor failed: {e}"))?;
            let mut session_guard = sess
                .lock()
                .map_err(|e| format!("ort session lock poisoned: {e}"))?;
            NEURAL_RUNS.fetch_add(1, Ordering::Relaxed);
            let outputs = session_guard
                .run(ort::inputs![mel_tensor, f0_tensor])
                .map_err(|e| format!("ort run failed: {e}"))?;
            let output0 = outputs
                .into_iter()
                .next()
                .ok_or_else(|| "onnx returned no outputs".to_string())?;
            let (_shape, data) = output0
                .1
                .try_extract_tensor::<f32>()
                .map_err(|e| format!("ort output type mismatch: {e}"))?;
            Ok(data.to_vec())
        })();
        let _ = tx.send(result);
    });

    match rx.recv_timeout(timeout) {
        Ok(Ok(data)) => Ok(data),
        Ok(Err(e)) => Err(ModelRunError::Message(e)),
        Err(_) => Err(ModelRunError::TimedOut),
    }
}

/// Batched sibling of [`run_session_once`]: the same worker-thread +
/// `recv_timeout` containment, but for the equal-length batched tensors
/// built by `run_model_batch`.
///
/// The batch path needs the same timeout as the single path (see `run_model`; docs page).
fn run_session_batch_once(
    session: &Arc<Mutex<Session>>,
    n_mels: usize,
    mel_batch: Vec<f32>,
    f0_batch: Vec<f32>,
    n: usize,
    t: usize,
    timeout: std::time::Duration,
) -> Result<Vec<f32>, ModelRunError> {
    let sess = Arc::clone(session);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let result = (|| -> Result<Vec<f32>, String> {
            let mel_tensor = Tensor::from_array(([n, n_mels, t], mel_batch.into_boxed_slice()))
                .map_err(|e| format!("build batched mel tensor failed: {e}"))?;
            let f0_tensor = Tensor::from_array(([n, t], f0_batch.into_boxed_slice()))
                .map_err(|e| format!("build batched f0 tensor failed: {e}"))?;
            let mut session_guard = sess
                .lock()
                .map_err(|e| format!("ort session lock poisoned: {e}"))?;
            NEURAL_RUNS.fetch_add(1, Ordering::Relaxed);
            let outputs = session_guard
                .run(ort::inputs![mel_tensor, f0_tensor])
                .map_err(|e| format!("ort batch run failed: {e}"))?;
            let output0 = outputs
                .into_iter()
                .next()
                .ok_or_else(|| "onnx returned no outputs".to_string())?;
            let (_shape, data) = output0
                .1
                .try_extract_tensor::<f32>()
                .map_err(|e| format!("ort output type mismatch: {e}"))?;
            Ok(data.to_vec())
        })();
        let _ = tx.send(result);
    });

    match rx.recv_timeout(timeout) {
        Ok(Ok(data)) => Ok(data),
        Ok(Err(e)) => Err(ModelRunError::Message(e)),
        Err(_) => Err(ModelRunError::TimedOut),
    }
}

fn reset_shared_session() {
    if let Some(mutex) = SHARED_SESSION.get() {
        if let Ok(mut guard) = mutex.lock() {
            *guard = None;
        }
    }
}

/// Tracks which execution provider the live session actually uses.
///
/// Backed by an `RwLock` rather than a `OnceLock`: the EP can change while the
/// process is running (`update_ort_ep()` rebuilds the session when the user
/// switches device in the UI), and a `OnceLock` would keep reporting the very
/// first EP forever.
static ACTIVE_EP: OnceLock<RwLock<String>> = OnceLock::new();

/// Record the EP a freshly built session actually ended up on.
fn set_active_ep(ep: &str) {
    let slot = ACTIVE_EP.get_or_init(|| RwLock::new("unknown".to_string()));
    if let Ok(mut guard) = slot.write() {
        *guard = ep.to_string();
    }
}

/// Returns the EP the live session actually uses — e.g. `"coreml"` on macOS
/// ARM64, `"directml"` on Windows, `"webgpu"`, or `"cpu"`.  Returns
/// `"unknown"` before the first session has been built.
pub fn active_ep() -> String {
    ACTIVE_EP
        .get()
        .and_then(|slot| slot.read().ok().map(|g| g.clone()))
        .unwrap_or_else(|| "unknown".to_string())
}

/// Human-readable display name for [`active_ep`], for the UI's device readout.
///
/// `"CoreML"` / `"WebGPU"` / `"DirectML"` / `"CPU"`, or `""` when no session
/// has been built yet.  This must stay a runtime value — a hard-coded
/// compile-time backend name is what made the menu claim "GPU (CoreML)" while
/// inference was actually falling back to CPU.
pub fn active_backend_name() -> &'static str {
    match active_ep().as_str() {
        "coreml" => "CoreML",
        "webgpu" => "WebGPU",
        "directml" => "DirectML",
        "cpu" => "CPU",
        _ => "",
    }
}

fn ensure_ort_init() -> Result<(), String> {
    crate::vocoder_ort_session::ensure_ort_backend();
    match ORT_INIT.get_or_init(|| {
        // Try to commit our desired environment config (name, etc.).
        // If commit() returns false, the environment was already committed
        // by another module (e.g. FCPE or HNSEP init ran first) — that's
        // perfectly fine; the active environment is still valid.
        ort::init().with_name("hifishifter").commit();

        // Ensure the environment is actually created before we proceed.
        // Environment::current() lazily creates the OrtEnv from the committed
        // options and caches it for all subsequent calls.
        if let Err(e) = ort::environment::Environment::current() {
            return Err(format!("failed to create ORT environment: {e}"));
        }

        log::warn!("[ort] initialized: {}", ort::info());
        let providers = crate::vocoder_ort_session::diagnose_available_providers();
        log::warn!("[ort] available providers: {providers:?}");
        Ok(())
    }) {
        Ok(()) => Ok(()),
        Err(e) => Err(e.clone()),
    }
}

fn build_session_with_ep(onnx_path: &Path) -> Result<Session, String> {
    let (session, ep) = crate::vocoder_ort_session::build_ort_session(
        onnx_path,
        crate::vocoder_ort_session::OrtSessionRole::Vocoder,
    )?;
    set_active_ep(&ep);
    Ok(session)
}

#[derive(Debug, Clone, Deserialize)]
struct NsfHifiganConfig {
    sampling_rate: u32,
    num_mels: usize,
    hop_size: usize,
    n_fft: usize,
    win_size: usize,
    fmin: f32,
    fmax: f32,
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var(name)
        .ok()
        .map(|s| s.trim().trim_matches('"').to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

/// On macOS the CoreML-compatible model variant (static Pad pads) is used
/// because the stock model's dynamic Pad input cannot be compiled by the
/// CoreML EP ("output_features has no value for 'Sub_output_0'").  The
/// variant is numerically identical to the stock model, so Intel macOS
/// (CPU-only) can use it too, and macOS bundles only this single model.
fn vocoder_model_filename() -> &'static str {
    if cfg!(target_os = "macos") {
        "pc_nsf_hifigan_coreml.onnx"
    } else {
        "pc_nsf_hifigan.onnx"
    }
}

fn default_model_dir_guess() -> Option<PathBuf> {
    // Dev environment: model under CARGO_MANIFEST_DIR/resources/models/nsf_hifigan/
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let p = manifest
        .join("resources")
        .join("models")
        .join("nsf_hifigan");
    let has_model =
        p.join(vocoder_model_filename()).is_file() || p.join("pc_nsf_hifigan.onnx").is_file();
    if has_model && p.join("config.json").is_file() {
        return Some(p);
    }

    // Dev-tree fallback: the model still lives under the app crate's `resources/` (what gets
    // packaged); without looking there the kernel's own tests would fail on "model not in the
    // kernel dir", which is not a defect of the code under test.
    if let Some(app_p) = manifest.parent().map(|p| {
        p.join("src-tauri")
            .join("resources")
            .join("models")
            .join("nsf_hifigan")
    }) {
        let has_model = app_p.join(vocoder_model_filename()).is_file()
            || app_p.join("pc_nsf_hifigan.onnx").is_file();
        if has_model && app_p.join("config.json").is_file() {
            return Some(app_p);
        }
    }

    // Release/portable: the model sits in the models/ dir next to the executable
    // (CARGO_MANIFEST_DIR points at the build machine in release builds and does not exist there).
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            let p = exe_dir.join("models").join("nsf_hifigan");
            let has_model = p.join(vocoder_model_filename()).is_file()
                || p.join("pc_nsf_hifigan.onnx").is_file();
            if has_model && p.join("config.json").is_file() {
                return Some(p);
            }
        }
    }

    None
}

fn resolve_model_paths() -> Result<(PathBuf, PathBuf), String> {
    // Returns (onnx_path, config_path)
    if let Some(onnx) = env_path("HIFISHIFTER_NSF_HIFIGAN_ONNX") {
        let dir = onnx.parent().map(|p| p.to_path_buf()).unwrap_or_default();
        let cfg = env_path("HIFISHIFTER_NSF_HIFIGAN_CONFIG")
            .or_else(|| {
                let p = dir.join("config.json");
                if p.is_file() {
                    Some(p)
                } else {
                    None
                }
            })
            .unwrap_or_else(|| dir.join("config.json"));
        return Ok((onnx, cfg));
    }

    if let Some(dir) = crate::nsf_hifigan_model_dir()
        .map(|p| p.to_path_buf())
        .or_else(|| env_path("HIFISHIFTER_NSF_HIFIGAN_MODEL_DIR"))
        .or_else(default_model_dir_guess)
    {
        let preferred = dir.join(vocoder_model_filename());
        let onnx = if preferred.is_file() {
            preferred
        } else {
            dir.join("pc_nsf_hifigan.onnx")
        };
        let cfg = dir.join("config.json");
        if onnx.is_file() && cfg.is_file() {
            return Ok((onnx, cfg));
        }
    }

    Err(
        "NSF-HiFiGAN ONNX model not found. Set HIFISHIFTER_NSF_HIFIGAN_ONNX (or HIFISHIFTER_NSF_HIFIGAN_MODEL_DIR)."
            .to_string(),
    )
}

fn read_config(path: &Path) -> Result<NsfHifiganConfig, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("read config.json failed: {e}"))?;
    let cfg = serde_json::from_slice::<NsfHifiganConfig>(&bytes)
        .map_err(|e| format!("parse config.json failed: {e}"))?;
    // Reject an odd difference here: the pad split of `mel_from_audio_fast` (left = d/2, right =
    // (d+1)/2) and the frame count of `mel_frame_count` only agree when `win_size - hop_size` is
    // even (2048/512 today). Fail at config load rather than with a one-frame mel/f0 mismatch at
    // runtime. Only the base config is constrained; per-keyShift ShiftPlan windows vary with
    // factor.
    if !(cfg.win_size.saturating_sub(cfg.hop_size)).is_multiple_of(2) {
        return Err(format!(
            "parse config.json failed: (win_size - hop_size) must be even, got {} - {}",
            cfg.win_size, cfg.hop_size
        ));
    }
    Ok(cfg)
}

pub fn probe_load() -> Result<String, String> {
    ensure_ort_init()?;
    let (onnx_path, cfg_path) = resolve_model_paths()?;
    let cfg = read_config(&cfg_path)?;

    // Create a session (this also validates that the model is loadable by ORT).
    let mut session = build_session_with_ep(&onnx_path)?;

    // Best-effort smoke run to ensure inputs/outputs are compatible.
    // Build test tensors from the session's actual input metadata so the
    // probe works for both dynamic-shape sessions (CPU/WebGPU, tiny test
    // frames) and fixed-shape CoreML sessions (4096 frames).
    use ort::value::{Tensor, ValueType};
    let mut input_pairs: Vec<(String, ort::value::Value)> = Vec::new();
    for input in session.inputs() {
        let (tensor_ty, shape) = match input.dtype() {
            ValueType::Tensor { ty, shape, .. } => (ty, shape),
            _ => continue,
        };
        if *tensor_ty != ort::value::TensorElementType::Float32 {
            continue;
        }
        if shape.contains(&0) {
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
                    4
                }
            })
            .collect();
        let total: usize = test_shape.iter().product::<usize>().max(1);
        let data: Vec<f32> = vec![0.0f32; total];
        let tensor = Tensor::from_array((test_shape, data.into_boxed_slice()))
            .map_err(|e| format!("probe: tensor '{}' creation failed: {e}", input.name()))?;
        input_pairs.push((input.name().to_string(), tensor.into()));
    }
    if input_pairs.is_empty() {
        return Err("probe: no f32 tensor inputs found".to_string());
    }
    let outputs = session
        .run(input_pairs)
        .map_err(|e| format!("ort session run failed: {e}"))?;
    let output0 = outputs
        .into_iter()
        .next()
        .ok_or_else(|| "ort returned no outputs".to_string())?;
    let (_shape, data) = output0
        .1
        .try_extract_tensor::<f32>()
        .map_err(|e| format!("ort output extract failed: {e}"))?;
    if data.is_empty() {
        return Err("ort output tensor is empty".to_string());
    }

    Ok(format!(
        "nsf_hifigan_onnx: OK\n  onnx: {}\n  cfg: {}\n  sr={} mels={} hop={} n_fft={} win={} fmin={} fmax={}",
        onnx_path.display(),
        cfg_path.display(),
        cfg.sampling_rate,
        cfg.num_mels,
        cfg.hop_size,
        cfg.n_fft,
        cfg.win_size,
        cfg.fmin,
        cfg.fmax
    ))
}

fn reflect_index(i: isize, len: usize) -> usize {
    if len <= 1 {
        return 0;
    }
    let period = 2 * ((len as isize) - 1);
    let mut m = i % period;
    if m < 0 {
        m += period;
    }
    if m < len as isize {
        m as usize
    } else {
        (period - m) as usize
    }
}

fn reflect_pad_into(y: &[f32], left: usize, right: usize, out: &mut Vec<f32>) {
    out.clear();
    if y.is_empty() {
        out.resize(left + right, 0.0);
        return;
    }
    let len = y.len();
    out.reserve(left + len + right);
    for i in -(left as isize)..0 {
        out.push(y[reflect_index(i, len)]);
    }
    // Copy the middle body directly.
    out.extend_from_slice(y);
    for i in (len as isize)..((len as isize) + (right as isize)) {
        out.push(y[reflect_index(i, len)]);
    }
}

fn hann_window(len: usize) -> Vec<f32> {
    if len == 0 {
        return vec![];
    }
    if len == 1 {
        return vec![1.0];
    }

    let denom = (len - 1) as f32;
    let mut w = Vec::with_capacity(len);
    for n in 0..len {
        let x = (2.0 * std::f32::consts::PI * (n as f32)) / denom;
        w.push(0.5 - 0.5 * x.cos());
    }
    w
}

/// Quantization step of keyShift (semitones): 1/4 semitone = 25 cents. Finer is closer to
/// OpenUtau's continuous curve but multiplies [`ShiftPlan`]s (one FFT plan per step); +/-12
/// semitones gives 97 steps, and 25 cents is far below the formant-position JND.
const KEY_SHIFT_QUANTUM_SEMITONES: f32 = 0.25;

/// Valid range of the formant-shift curve (cents). The UI descriptor and project range are
/// pinned to +/-1200 (see the v5 invalidation note in `synth_clip_cache`); the kernel pins it
/// again at the single cents->keyShift conversion ([`formant_shifts_for_frames`]), because a
/// project file is external input and an out-of-range value would degrade the analysis window to
/// the [`shift_n_fft`] floor n_fft=4 and silently produce garbage mel.
const FORMANT_SHIFT_CENTS_LIMIT: f32 = 1200.0;

/// Quantizes keyShift to a finite set of steps. A continuous curve would give a different
/// `n_fft` per frame and rebuild the FFT plan every frame; quantizing in the keyShift domain
/// (not the `n_fft` domain) bounds the plan count and maps a step to one `n_fft` always.
pub fn quantize_key_shift(key_shift_semitones: f32) -> f32 {
    if !key_shift_semitones.is_finite() {
        return 0.0;
    }
    (key_shift_semitones / KEY_SHIFT_QUANTUM_SEMITONES).round() * KEY_SHIFT_QUANTUM_SEMITONES
}

/// FFT length of a quantized keyShift step: `n_fft_new = round(n_fft * 2^(keyShift/12))`, at
/// least 4 (usability floor of `rustfft`; OpenUtau also needs `length >= 4`) and at most twice
/// the base length (keyShift is already clamped to +/-12 semitones; this is a numeric backstop).
pub fn shift_n_fft(key_shift_semitones: f32, base_n_fft: usize, base_win: usize) -> usize {
    let factor = 2.0f32.powf(key_shift_semitones / 12.0);
    let n = (base_n_fft as f32 * factor).round();
    let n = if n.is_finite() && n >= 4.0 {
        n as usize
    } else {
        4
    };
    n.min(base_n_fft.max(base_win).saturating_mul(2).max(4))
}

/// Analysis config of one quantized keyShift step (FFT plan + window + magnitude scale +
/// reflect pad). Unlike the fixed 2048 plan of [`NsfHifiganOnnx::mel_from_audio_fast`],
/// per-frame keyShift needs plans varying with `n_fft`; each step's result is cached here.
struct ShiftPlan {
    /// FFT length of this step (= window length; `n_fft == win_size` in OpenUtau).
    n_fft: usize,
    fft: Arc<dyn Fft<f32>>,
    /// Window centered to `n_fft` length (it may be shorter; torch pads it centered).
    window: Vec<f32>,
    frame_buf: Vec<Complex32>,
    /// `base_win / win_size_new`: compensates the overall magnitude scaling from the window change.
    bin_scale: f32,
    /// Left reflect-pad length `(win_size_new - hop) / 2`.
    pad_left: usize,
}

impl ShiftPlan {
    /// Builds one step's analysis config: `win_size_new = round(base_win * factor)` and the same
    /// value as the FFT length (always equal in OpenUtau's `PitchAdjustableMelSpectrogram`).
    /// The equality also makes the frame count independent of keyShift (`factor` cancels in
    /// `1 + (n - hop)/hop`); otherwise the mel and f0 time axes would misalign.
    fn new(
        key_shift_semitones: f32,
        n_fft: usize,
        base_win: usize,
        hop: usize,
    ) -> Result<Self, String> {
        if hop == 0 || n_fft == 0 {
            return Err("mel: invalid config".to_string());
        }
        // Window length = FFT length (see above): symmetric Hann, no centering (offset is 0).
        let win_size = n_fft;
        let window = hann_window(win_size);

        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(n_fft);

        // binScale compensates the window change (OpenUtau: winSize / winSizeNew); 1.0 at
        // keyShift == 0, matching mel_from_audio_fast.
        let bin_scale = if key_shift_semitones.abs() > 1e-6 {
            base_win.max(1) as f32 / win_size.max(1) as f32
        } else {
            1.0
        };

        let pad_left = ((win_size as isize - hop as isize) / 2).max(0) as usize;

        Ok(Self {
            n_fft,
            fft,
            window,
            frame_buf: vec![Complex32::new(0.0, 0.0); n_fft],
            bin_scale,
            pad_left,
        })
    }
}

fn hz_to_mel_slaney(hz: f32) -> f32 {
    let f_min = 0.0;
    let f_sp = 200.0 / 3.0;
    let min_log_hz = 1000.0;
    let min_log_mel = (min_log_hz - f_min) / f_sp;
    let logstep = (6.4f32).ln() / 27.0;

    if hz >= min_log_hz {
        min_log_mel + (hz / min_log_hz).ln() / logstep
    } else {
        (hz - f_min) / f_sp
    }
}

fn mel_to_hz_slaney(mel: f32) -> f32 {
    let f_min = 0.0;
    let f_sp = 200.0 / 3.0;
    let min_log_hz = 1000.0;
    let min_log_mel = (min_log_hz - f_min) / f_sp;
    let logstep = (6.4f32).ln() / 27.0;

    if mel >= min_log_mel {
        min_log_hz * (logstep * (mel - min_log_mel)).exp()
    } else {
        f_min + f_sp * mel
    }
}

fn mel_filterbank_slaney(
    sr: u32,
    n_fft: usize,
    n_mels: usize,
    fmin: f32,
    fmax: f32,
) -> Array2<f32> {
    let n_freqs = n_fft / 2 + 1;

    let mel_min = hz_to_mel_slaney(fmin.max(0.0));
    let mel_max = hz_to_mel_slaney(fmax.max(fmin));

    let mut mel_points = Vec::with_capacity(n_mels + 2);
    for i in 0..(n_mels + 2) {
        let t = i as f32 / (n_mels + 1) as f32;
        mel_points.push(mel_min + (mel_max - mel_min) * t);
    }

    let mut hz_points = Vec::with_capacity(n_mels + 2);
    for &m in &mel_points {
        hz_points.push(mel_to_hz_slaney(m));
    }

    let mut fftfreqs = Vec::with_capacity(n_freqs);
    for i in 0..n_freqs {
        fftfreqs.push((i as f32) * (sr as f32) / (n_fft as f32));
    }

    let mut weights = Array2::<f32>::zeros((n_mels, n_freqs));
    for m in 0..n_mels {
        let f_left = hz_points[m];
        let f_center = hz_points[m + 1];
        let f_right = hz_points[m + 2];

        let fdiff_left = (f_center - f_left).max(1e-6);
        let fdiff_right = (f_right - f_center).max(1e-6);

        for (i, &f) in fftfreqs.iter().enumerate() {
            let lower = (f - f_left) / fdiff_left;
            let upper = (f_right - f) / fdiff_right;
            weights[[m, i]] = lower.min(upper).max(0.0);
        }

        // Slaney normalization.
        let enorm = 2.0 / (f_right - f_left).max(1e-6);
        for i in 0..n_freqs {
            weights[[m, i]] *= enorm;
        }
    }

    weights
}

fn dynamic_range_compression_ln(x: f32) -> f32 {
    (x.max(1e-9)).ln()
}

fn midi_to_hz(midi: f64) -> f32 {
    if !(midi.is_finite() && midi > 0.0) {
        return 0.0;
    }
    let hz = 440.0 * (2.0f64).powf((midi - 69.0) / 12.0);
    if hz.is_finite() {
        hz as f32
    } else {
        0.0
    }
}

fn linear_resample_mono(input: &[f32], in_rate: u32, out_rate: u32) -> Vec<f32> {
    if input.is_empty() {
        return vec![];
    }
    if in_rate == out_rate {
        return input.to_vec();
    }
    if input.len() < 2 {
        return input.to_vec();
    }

    let ratio = out_rate as f64 / in_rate as f64;
    let out_frames = ((input.len() as f64) * ratio).round().max(1.0) as usize;

    // collect() allocates the capacity and writes in one go, avoiding overhead.
    (0..out_frames)
        .map(|of| {
            let t_in = (of as f64) / ratio;
            let i0 = t_in.floor() as isize;
            let frac = (t_in - (i0 as f64)) as f32;
            let i0 = i0.clamp(0, (input.len() - 1) as isize) as usize;
            let i1 = (i0 + 1).min(input.len() - 1);
            let a = input[i0];
            let b = input[i1];
            a + (b - a) * frac
        })
        .collect()
}

fn linear_resample_mono_into(input: &[f32], in_rate: u32, out_rate: u32, out: &mut Vec<f32>) {
    out.clear();
    if input.is_empty() {
        return;
    }

    if in_rate == out_rate || input.len() < 2 {
        out.extend_from_slice(input);
        return;
    }

    let ratio = out_rate as f64 / in_rate as f64;
    let out_frames = ((input.len() as f64) * ratio).round().max(1.0) as usize;

    // extend() pushes into the buffer, avoiding the memset of resize(0.0).
    out.extend((0..out_frames).map(|of| {
        let t_in = (of as f64) / ratio;
        let i0 = t_in.floor() as isize;
        let frac = (t_in - (i0 as f64)) as f32;
        let i0 = i0.clamp(0, (input.len() - 1) as isize) as usize;
        let i1 = (i0 + 1).min(input.len() - 1);
        let a = input[i0];
        let b = input[i1];
        a + (b - a) * frac
    }));
}

/// Process-wide shared ORT Session container; the Mutex lets us swap the Session to switch EPs.
struct SharedVocoder {
    runtime: Arc<Mutex<Session>>,
    cfg: NsfHifiganConfig,
    identity: blake3::Hash,
}
static SHARED_SESSION: OnceLock<Mutex<Option<Arc<SharedVocoder>>>> = OnceLock::new();

/// Streams a hash of the full model/config content; runs only when the worker builds a session,
/// never guessing the version from path/size/head/tail.
fn digest_model_files(onnx: &Path, config: &Path) -> Result<blake3::Hash, String> {
    use std::io::Read;
    let mut hash = blake3::Hasher::new();
    hash.update(b"hifigan-model-and-config-v1");
    for path in [onnx, config] {
        let mut file =
            std::fs::File::open(path).map_err(|e| format!("vocoder identity open failed: {e}"))?;
        let length = file
            .metadata()
            .map_err(|e| format!("vocoder identity metadata failed: {e}"))?
            .len();
        hash.update(&length.to_le_bytes());
        let mut buffer = [0_u8; 64 * 1024];
        loop {
            let count = file
                .read(&mut buffer)
                .map_err(|e| format!("vocoder identity read failed: {e}"))?;
            if count == 0 {
                break;
            }
            hash.update(&buffer[..count]);
        }
    }
    Ok(hash.finalize())
}

/// Content namespace of the really loaded model/config/EP; callers read it only when the offline
/// worker enters the processor.
pub fn cache_identity() -> Result<String, String> {
    Ok(get_or_init_shared_session()?.identity.to_hex().to_string())
}

/// Content digest of the model file, computed lazily once and cached. It reads the file and
/// hashes with blake3 without building a session (unlike [`cache_identity`]), so whole-clip
/// render keys can be computed on command/snapshot paths. `None` when the file is missing or
/// unreadable; keys then omit the model identity (extra misses, never false hits).
pub fn model_digest_cached() -> Option<&'static str> {
    static DIGEST: OnceLock<Option<String>> = OnceLock::new();
    DIGEST
        .get_or_init(|| {
            let (onnx, cfg) = resolve_model_paths().ok()?;
            digest_model_files(&onnx, &cfg)
                .ok()
                .map(|d| d.to_hex().to_string())
        })
        .as_deref()
}

/// Number of real model runs (failed attempts included, session smoke tests excluded), for
/// non-realtime performance acceptance.
pub fn inference_runs() -> u64 {
    NEURAL_RUNS.load(Ordering::Relaxed)
}

/// Bumping this epoch makes every thread-local reload its ONNX instance to follow an EP switch.
static SESSION_EPOCH: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Drop the shared ORT session to release GPU memory. Called on app exit.
///
/// Uses try_lock with a short spin to avoid blocking indefinitely if
/// another thread is stuck holding the session lock (e.g. during a
/// hung GPU operation on WSL2/Lavapipe).
pub fn drop_shared_session() {
    if let Some(mutex) = SHARED_SESSION.get() {
        // Try to acquire the lock for up to ~500ms before giving up.
        // At shutdown we don't want to block the main thread forever.
        for _ in 0..10 {
            if let Ok(mut guard) = mutex.try_lock() {
                *guard = None;
                log::warn!("[nsf_hifigan] shared session dropped");
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        log::error!(
            "[nsf_hifigan] WARNING: could not acquire SHARED_SESSION lock at shutdown — giving up"
        );
    }
}

/// Initializes (or fetches) the global Session. Key constraint: the container lock is never held
/// across a build (builds take seconds and can hang on driver problems). Flow: quick check under
/// the container lock, release, build under the global build lock, write back; if the EP
/// generation changed meanwhile, discard and rebuild (up to 3 times). D3D12/DML creation is
/// serialized inside the builder by `session_build_lock`; the smoke test runs outside it.
fn get_or_init_shared_session(
) -> Result<Arc<SharedVocoder>, crate::vocoder_ort_session::SessionBuildError> {
    let mutex = SHARED_SESSION.get_or_init(|| Mutex::new(None));
    // Fast path: clone and return an existing session.
    if let Some(session) = mutex
        .lock()
        .map_err(|e| format!("SHARED_SESSION lock poisoned: {e}"))?
        .clone()
    {
        return Ok(session);
    }

    // Global single-flight lock: one session build (create + smoke test) at a time. DirectML
    // device creation and first inference must not run concurrently with other DML operations
    // (driver hang, see ort_session::session_build_lock). A second arrival waits and reuses the
    // result via the double check below. A hang is bounded by the smoke-test timeout
    // (SMOKE_TEST_TIMEOUT, DirectML 10 s; then DirectML is disabled and waiters continue on CPU).
    // Bounded wait (20 s): on timeout return Err, so this clip fails but the pass continues.
    let _build_flight =
        crate::vocoder_ort_session::acquire_session_build_lock(std::time::Duration::from_secs(20))?;
    // Double check: another thread (async prewarm after a device switch) may have built it
    // meanwhile.
    if let Some(session) = mutex
        .lock()
        .map_err(|e| format!("SHARED_SESSION lock poisoned: {e}"))?
        .clone()
    {
        return Ok(session);
    }

    // A device switch during the build (EP generation advanced) makes this result stale: discard
    // and rebuild with the current settings, at most 3 times.
    for _ in 0..3 {
        let generation_before = crate::vocoder_ort_session::ep_settings_generation();
        ensure_ort_init()?;
        let (onnx_path, cfg_path) = resolve_model_paths()?;
        let digest = digest_model_files(&onnx_path, &cfg_path)?;
        let cfg = read_config(&cfg_path)?;
        let (session, ep) = crate::vocoder_ort_session::build_ort_session(
            &onnx_path,
            crate::vocoder_ort_session::OrtSessionRole::Vocoder,
        )?;
        if digest_model_files(&onnx_path, &cfg_path)? != digest {
            return Err("vocoder model/config changed during session build".into());
        }
        let mut identity = blake3::Hasher::new();
        identity.update(digest.as_bytes());
        identity.update(ep.as_bytes());
        identity.update(&crate::synth_clip_cache::RENDER_PIPELINE_VERSION.to_le_bytes());
        identity.update(&chunk_max_frames().to_le_bytes());
        // The overlap length must be part of the identity: it fixes the chunk start grid
        // (`step = chunk - overlap`) and thus which mel span each cache entry covers; without it a
        // new grid would share keys with old-grid entries and hits would be misaligned.
        identity.update(&chunk_overlap_frames().to_le_bytes());
        set_active_ep(&ep);
        if crate::vocoder_ort_session::ep_settings_generation() != generation_before {
            log::warn!("[nsf_hifigan] inference device changed during session build — rebuilding with the new EP");
            continue;
        }
        let mut guard = mutex
            .lock()
            .map_err(|e| format!("SHARED_SESSION lock poisoned: {e}"))?;
        // Another thread (async prewarm / concurrent render thread) may have built it: reuse the
        // existing session, avoiding a pointless replacement and a repeated smoke test.
        if let Some(existing) = guard.as_ref() {
            return Ok(existing.clone());
        }
        let arc = Arc::new(SharedVocoder {
            runtime: Arc::new(Mutex::new(session)),
            cfg,
            identity: identity.finalize(),
        });
        *guard = Some(arc.clone());
        return Ok(arc);
    }
    Err("inference device kept changing during session build".into())
}

pub fn update_ort_ep(choice: &str, device_id: Option<i32>) {
    let ep_str = choice.trim().to_lowercase();

    // Store the runtime EP override (kept in the ort_session module).
    crate::vocoder_ort_session::set_runtime_ep_override(Some(ep_str));
    // Store the DirectML device ID override.
    crate::vocoder_ort_session::set_runtime_dml_device_id(device_id);

    // Reset the global Session; the next render request recreates it with the new EP.
    if let Some(mutex) = SHARED_SESSION.get() {
        if let Ok(mut guard) = mutex.lock() {
            *guard = None;
        }
    }

    // Bump the epoch so all TLS caches discard their local NsfHifiganOnnx and reload.
    SESSION_EPOCH.fetch_add(1, std::sync::atomic::Ordering::SeqCst);

    // Clear the active EP: the session is rebuilt lazily, and the old EP must not be reported
    // until a render builds the new one (else the menu shows GPU while running on CPU).
    set_active_ep("unknown");

    // Async prewarm: rebuild the session with the new EP in the background (builds take seconds
    // and can fail on driver problems), keeping it off the render hot path; renders only wait on
    // the build lock and reuse the result. Failures are only logged; the next load retries. Test
    // processes must not leave stray build threads: see `async_session_prewarm_enabled`.
    if !crate::vocoder_ort_session::async_session_prewarm_enabled() {
        return;
    }
    std::thread::Builder::new()
        .name("ort-session-prewarm-vocoder".into())
        .spawn(|| {
            if let Err(e) = get_or_init_shared_session() {
                log::warn!("[nsf_hifigan] session pre-warm failed: {e}");
            }
        })
        .ok();
}

pub struct NsfHifiganOnnx {
    cfg: NsfHifiganConfig,
    /// Mel filterbank matrix, shape [n_mels, n_freqs], precomputed and read-only.
    mel_fb_matrix: Array2<f32>,
    window: Vec<f32>,
    fft: Arc<dyn Fft<f32>>,
    fft_buf: Vec<Complex32>,
    pad_buf: Vec<f32>,
    audio_resample_buf: Vec<f32>,
    /// Analysis config cache for per-frame keyShift (gender / formant shift), indexed by `n_fft`.
    /// keyShift is quantized by [`quantize_key_shift`], so entries are bounded by the step count.
    shift_plans: HashMap<usize, ShiftPlan>,
    /// Shared ORT Session; Arc<Mutex<>> makes multi-thread reuse safe.
    session: Arc<Mutex<Session>>,
    /// Epoch this instance was loaded in, used to detect reloads.
    epoch: usize,
    /// True when the ORT session's batch dimension is pinned to 1
    /// (DirectML session builder overrides batch=1; CoreML also pins batch=1).
    /// When true, batched tensors with B>1 are invalid and must run sequentially.
    batch_pinned_to_one: bool,
}

/// Detect whether the current ONNX session has its batch dimension pinned to 1.
///
/// DirectML sessions are built with `.with_dimension_override("batch", 1)` to
/// avoid dynamic-shape GPU shaders, so they cannot accept a batched input with
/// B>1. CoreML sessions are likewise pinned to batch=1. CPU/WebGPU sessions
/// usually keep the model's dynamic batch dimension and can run real batches.
fn session_batch_pinned_to_one(session: &Arc<Mutex<Session>>) -> bool {
    let Ok(guard) = session.lock() else {
        // If we cannot inspect the session, prefer the safe sequential path.
        return true;
    };

    let mut has_fixed_batch = false;
    let mut has_dynamic_batch = false;
    for input in guard.inputs() {
        if let ort::value::ValueType::Tensor { shape, .. } = input.dtype() {
            match shape.first().copied() {
                Some(1) => has_fixed_batch = true,
                Some(-1) => has_dynamic_batch = true,
                _ => {}
            }
        }
    }
    has_fixed_batch && !has_dynamic_batch
}

impl NsfHifiganOnnx {
    /// The error is a [`SessionBuildError`](crate::vocoder_ort_session::SessionBuildError), not a
    /// bare `String`: the caller must tell "lease busy" (transient, not cached) from other
    /// failures.
    fn load() -> Result<Self, crate::vocoder_ort_session::SessionBuildError> {
        let current_epoch = SESSION_EPOCH.load(std::sync::atomic::Ordering::SeqCst);
        let shared = get_or_init_shared_session()?;
        let cfg = shared.cfg.clone();

        if cfg.sampling_rate == 0 || cfg.num_mels == 0 || cfg.hop_size == 0 || cfg.n_fft == 0 {
            return Err("invalid NSF-HiFiGAN config.json".into());
        }
        // `win_size` must be positive and not below `hop_size`: the `mel_frame_count` contract
        // (`1 + (n - hop)/hop`) implies `win >= hop`, otherwise it disagrees with the real frame
        // count of `mel_from_audio_fast` and an active formant curve fails in
        // `compute_shifted_mel`. Rejecting at load time gives a clearer error.
        if cfg.win_size == 0 || cfg.win_size < cfg.hop_size {
            return Err(format!(
                "invalid NSF-HiFiGAN config.json: win_size ({}) must be >= hop_size ({})",
                cfg.win_size, cfg.hop_size
            )
            .into());
        }

        // Get (or init) the global shared Session, removing per-thread cold starts.
        let session = shared.runtime.clone();

        let mel_fb_matrix = mel_filterbank_slaney(
            cfg.sampling_rate,
            cfg.n_fft,
            cfg.num_mels,
            cfg.fmin,
            cfg.fmax,
        );

        let window = hann_window(cfg.win_size);
        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(cfg.n_fft);
        let fft_buf: Vec<Complex32> = vec![Complex32::new(0.0, 0.0); cfg.n_fft];

        let batch_pinned_to_one = session_batch_pinned_to_one(&session);

        Ok(Self {
            cfg,
            mel_fb_matrix,
            window,
            fft,
            fft_buf,
            pad_buf: Vec::new(),
            audio_resample_buf: Vec::new(),
            shift_plans: HashMap::new(),
            session,
            batch_pinned_to_one,
            epoch: current_epoch,
        })
    }

    fn mel_from_audio_fast(&mut self, audio: &[f32]) -> Result<Vec<f32>, String> {
        let hop = self.cfg.hop_size;
        let win_size = self.cfg.win_size;
        let n_fft = self.cfg.n_fft;

        if win_size == 0 || hop == 0 || n_fft == 0 {
            return Err("mel: invalid config".to_string());
        }
        if self.window.len() != win_size {
            return Err("mel: window length mismatch".to_string());
        }
        if self.fft_buf.len() != n_fft {
            return Err("mel: fft buffer length mismatch".to_string());
        }

        let pad_left = ((win_size as isize - hop as isize) / 2).max(0) as usize;
        let pad_right = ((win_size as isize - hop as isize + 1) / 2).max(0) as usize;
        reflect_pad_into(audio, pad_left, pad_right, &mut self.pad_buf);
        let y: &[f32] = self.pad_buf.as_slice();

        let n_freqs = n_fft / 2 + 1;

        if y.len() < win_size {
            // Empty audio: return an all-zero mel matrix (ln(1e-9) after log compression).
            let n_frames = 1usize;
            let fill = dynamic_range_compression_ln(0.0);
            return Ok(vec![fill; self.cfg.num_mels * n_frames]);
        }

        let n_frames = 1 + (y.len().saturating_sub(win_size)) / hop;

        // Accumulate all frame magnitudes into mag_matrix [n_freqs, n_frames], then one matrix
        // multiply replaces the double loop and auto-vectorizes with SIMD.
        let mut mag_matrix = Array2::<f32>::zeros((n_freqs, n_frames));

        for frame in 0..n_frames {
            let start = frame * hop;

            let windowed = &y[start..start + win_size];
            for (buf_c, (&v, &win)) in self.fft_buf[..win_size]
                .iter_mut()
                .zip(windowed.iter().zip(&self.window))
            {
                *buf_c = Complex32::new(v * win, 0.0);
            }
            self.fft_buf[win_size..n_fft].fill(Complex32::new(0.0, 0.0));

            self.fft.process(&mut self.fft_buf);

            for f in 0..n_freqs {
                let c = self.fft_buf[f];
                mag_matrix[[f, frame]] = (c.re * c.re + c.im * c.im).sqrt();
            }
        }

        // Apply dynamic-range compression per element and flatten to a [n_mels * n_frames]
        // Vec<f32>.
        let mel: Vec<f32> = self
            .mel_fb_matrix
            .dot(&mag_matrix)
            .into_iter()
            .map(dynamic_range_compression_ln)
            .collect();

        Ok(mel)
    }

    /// Per-frame keyShift mel extraction (gender / formant shift), aligned to OpenUtau
    /// hifisampler's `PitchAdjustableMelSpectrogram`: FFT length and window scale by
    /// `factor = 2^(keyShift/12)` (hop unchanged), projected with the original mel basis, the
    /// magnitude spectrum is truncated/zero-padded and multiplied by `binScale`; the scaled window
    /// shifts the spectral envelope, which moves the formants.
    ///
    /// The caller guarantees `shifts.len() == frame count` ([`mel_frame_count`]); all-zero shifts
    /// must use [`Self::mel_from_audio_fast`] (see [`extract_mel_with_shifts`]) to keep the
    /// zero-offset path sample-exact.
    ///
    /// Two deliberate differences from OpenUtau: symmetric Hann (HiFiShifter's pipeline
    /// convention) instead of periodic Hann, and keyShift quantized by the caller.
    fn mel_from_audio_shifted(
        &mut self,
        audio: &[f32],
        shifts: &[f32],
    ) -> Result<Vec<f32>, String> {
        compute_shifted_mel(
            audio,
            shifts,
            &self.cfg,
            &self.mel_fb_matrix,
            &mut self.shift_plans,
        )
    }

    fn env_usize(name: &str) -> Option<usize> {
        std::env::var(name)
            .ok()
            .and_then(|s| s.trim().parse::<usize>().ok())
            .filter(|v| *v > 0)
    }

    /// Recovery after an inference timeout: disables the currently hung EP and rebuilds the
    /// session. Dispatch must follow active_ep: an unconditional `disable_coreml` left the latch
    /// unset on Windows DirectML / Linux WebGPU timeouts, so the new session used the same EP and
    /// every chunk waited another 120 s. Aligned with the smoke-test path (vocoder_ort_session).
    fn disable_hung_ep_and_rebuild(&mut self) -> Result<(), String> {
        match active_ep().as_str() {
            "directml" => crate::vocoder_ort_session::disable_directml(
                crate::vocoder_ort_session::effective_dml_device_id(),
                "vocoder inference timed out",
            ),
            "webgpu" => crate::vocoder_ort_session::disable_webgpu("vocoder inference timed out"),
            // macOS main path; setting it for other EPs (cpu etc.) is harmless: the latch is only
            // read there.
            _ => crate::vocoder_ort_session::disable_coreml("vocoder inference timed out"),
        }
        reset_shared_session();
        self.session = get_or_init_shared_session()?.runtime.clone();
        Ok(())
    }

    /// Run the vocoder on one mel/f0 pair covering `t` mel frames.
    ///
    /// Sessions keep the model's dynamic `time` axis on every platform, so the
    /// inputs go through verbatim and the output needs no trimming.  The
    /// Windows DirectML builder still pins `time` for shader specialisation,
    /// but a dimension override only drives graph specialisation — the session
    /// accepts any runtime length, and this path never padded for it.
    fn run_model(&mut self, mel: Vec<f32>, f0: Vec<f32>, t: usize) -> Result<Vec<f32>, String> {
        let n_mels = self.cfg.num_mels;
        let timeout = std::time::Duration::from_secs(120);

        // Clone the inputs before the first attempt.  If a GPU EP hangs, the
        // first attempt owns the original buffers on its worker thread and we
        // need fresh copies for the automatic EP-fallback retry.
        let retry_mel = mel.clone();
        let retry_f0 = f0.clone();

        let first = run_session_once(&self.session, n_mels, mel, f0, t, timeout);
        match first {
            Ok(data) => Ok(data),
            Err(ModelRunError::Message(e)) => Err(e),
            Err(ModelRunError::TimedOut) => {
                log::warn!(
                    "[nsf_hifigan] model inference timed out after {timeout:?}; disabling the hung EP and retrying with a fresh session"
                );
                self.disable_hung_ep_and_rebuild()?;

                match run_session_once(
                    &self.session,
                    n_mels,
                    retry_mel,
                    retry_f0,
                    t,
                    std::time::Duration::from_secs(120),
                ) {
                    Ok(data) => Ok(data),
                    Err(ModelRunError::Message(e)) => Err(e),
                    Err(ModelRunError::TimedOut) => Err(format!(
                        "model inference timed out again after EP fallback ({t} frames)"
                    )),
                }
            }
        }
    }

    /// Each item is (mel_vec, f0_vec, t) where t is the mel frame count.
    /// Returns Vec of output waveforms, each trimmed to its original expected length.
    fn run_model_batch(
        &mut self,
        items: &[(Vec<f32>, Vec<f32>, usize)],
    ) -> Result<Vec<Vec<f32>>, String> {
        if items.is_empty() {
            return Ok(vec![]);
        }
        if items.len() == 1 {
            let (mel, f0, t) = &items[0];
            return self.run_model(mel.clone(), f0.clone(), *t).map(|v| vec![v]);
        }
        let n = items.len();
        // Every item is zero-padded up to the longest one so the batch shares
        // a single rectangular tensor; results are trimmed back afterwards.
        let max_t = items.iter().map(|(_, _, t)| *t).max().unwrap_or(1);

        // Batched inference is only exact when no item needs padding.  The
        // model's f0 source-generator subgraph runs across the whole time
        // axis, so feeding a chunk zero-padded to a longer length changes the
        // audio in the *valid* region too (measured rel_l2 up to ~8% for a
        // 256-frame chunk padded to 1024 — and identically on CPU and CoreML,
        // so this is a property of the model, not of the execution provider).
        // Items of unequal length therefore run one at a time, which is also
        // what DirectML requires because its builder pins batch=1.
        let uniform_length = items.iter().all(|(_, _, t)| *t == max_t);
        if self.batch_pinned_to_one || !uniform_length {
            let mut results = Vec::with_capacity(items.len());
            for (mel, f0, t) in items {
                results.push(self.run_model(mel.clone(), f0.clone(), *t)?);
            }
            return Ok(results);
        }

        let n_mels = self.cfg.num_mels;
        let hop = self.cfg.hop_size;

        // Build batched mel [B, n_mels, max_t] and f0 [B, max_t], zero-padded
        let mut mel_batch = vec![0.0f32; n * n_mels * max_t];
        let mut f0_batch = vec![0.0f32; n * max_t];
        let mut out_lengths = Vec::with_capacity(n);

        for (i, (mel, f0, t)) in items.iter().enumerate() {
            // mel is (n_mels, t) column-major
            for m in 0..n_mels {
                let src_offset = m * t;
                let dst_offset = (i * n_mels + m) * max_t;
                mel_batch[dst_offset..dst_offset + t]
                    .copy_from_slice(&mel[src_offset..src_offset + t]);
            }
            f0_batch[i * max_t..i * max_t + t].copy_from_slice(f0);
            out_lengths.push(t * hop);
        }

        // Same protection as the single path: try, on timeout disable the hung EP and rebuild, try
        // again. The retry needs the original input (`run_session_batch_once` hands the Vec to a
        // helper thread), so clone it before the first attempt (as `run_model` does).
        let retry_mel_batch = mel_batch.clone();
        let retry_f0_batch = f0_batch.clone();
        let timeout = std::time::Duration::from_secs(120);
        let first = run_session_batch_once(
            &self.session,
            n_mels,
            mel_batch,
            f0_batch,
            n,
            max_t,
            timeout,
        );
        let all_output: Vec<f32> = match first {
            Ok(data) => data,
            Err(ModelRunError::Message(e)) => return Err(e),
            Err(ModelRunError::TimedOut) => {
                log::warn!(
                    "[nsf_hifigan] batched inference timed out after {timeout:?}; disabling the hung EP and retrying with a fresh session"
                );
                self.disable_hung_ep_and_rebuild()?;
                match run_session_batch_once(
                    &self.session,
                    n_mels,
                    retry_mel_batch,
                    retry_f0_batch,
                    n,
                    max_t,
                    std::time::Duration::from_secs(120),
                ) {
                    Ok(data) => data,
                    Err(ModelRunError::Message(e)) => return Err(e),
                    Err(ModelRunError::TimedOut) => {
                        return Err(format!(
                            "batched model inference timed out again after EP fallback ({n} x {max_t} frames)"
                        ));
                    }
                }
            }
        };

        // Split batched output back into per-clip results.
        // `get` instead of slicing: if the model output is shorter than expected, deliver an empty
        // segment rather than panic on the render thread (start itself may exceed
        // all_output.len()).
        let max_out_t = max_t * hop;
        let mut results = Vec::with_capacity(n);
        for (i, &expected_len) in out_lengths.iter().enumerate() {
            let start = i * max_out_t;
            let end = (start + expected_len).min(all_output.len());
            results.push(all_output.get(start..end).unwrap_or(&[]).to_vec());
        }
        Ok(results)
    }
}

/// Core of the per-frame keyShift mel computation, independent of the ORT session for testing.
/// Delegated by [`NsfHifiganOnnx::mel_from_audio_shifted`]; `cfg` / `mel_fb_matrix` /
/// `shift_plans` are parameters so tests verify spectral shifting without an inference session.
fn compute_shifted_mel(
    audio: &[f32],
    shifts: &[f32],
    cfg: &NsfHifiganConfig,
    mel_fb_matrix: &Array2<f32>,
    shift_plans: &mut HashMap<usize, ShiftPlan>,
) -> Result<Vec<f32>, String> {
    let hop = cfg.hop_size;
    let n_freqs = cfg.n_fft / 2 + 1;
    let n_mels = cfg.num_mels;

    if audio.is_empty() {
        let fill = dynamic_range_compression_ln(0.0);
        return Ok(vec![fill; n_mels]);
    }
    if hop == 0 || cfg.n_fft == 0 {
        return Err("mel: invalid config".to_string());
    }

    let n_frames = mel_frame_count(audio.len(), hop);
    if shifts.len() != n_frames {
        return Err(format!(
            "mel: {} key shifts for {} frames",
            shifts.len(),
            n_frames
        ));
    }

    // Stage 1: make sure every step used by this segment has a plan.
    let mut frame_nfft = Vec::with_capacity(n_frames);
    for &shift in shifts {
        let n_fft = shift_n_fft(shift, cfg.n_fft, cfg.win_size);
        if let std::collections::hash_map::Entry::Vacant(vacant) = shift_plans.entry(n_fft) {
            vacant.insert(ShiftPlan::new(shift, n_fft, cfg.win_size, hop)?);
        }
        frame_nfft.push(n_fft);
    }

    // Stage 2: accumulate per-frame magnitudes as [n_freqs, n_frames]; the fixed mel basis
    // matrix multiply (stage 3) matches the fast path and keeps ndarray's optimization.
    let mut mag_matrix = Array2::<f32>::zeros((n_freqs, n_frames));
    for (frame, &n_fft) in frame_nfft.iter().enumerate() {
        // Take the step's plan out for a mutable borrow (`frame_buf` is per-frame scratch) and put
        // it back right after so the cache is not lost.
        let mut plan = shift_plans
            .remove(&n_fft)
            .ok_or_else(|| "mel: shift plan missing".to_string())?;

        // Position of the frame's first sample in the unpadded coordinate system; reflect pad
        // wraps out-of-range samples, as in reflect_pad_into of mel_from_audio_fast.
        let start = frame as isize * hop as isize - plan.pad_left as isize;
        let len = audio.len();
        for i in 0..plan.n_fft {
            let j = start + i as isize;
            let sample = if j >= 0 && (j as usize) < len {
                audio[j as usize]
            } else {
                audio[reflect_index(j, len)]
            };
            plan.frame_buf[i] = Complex32::new(sample * plan.window[i], 0.0);
        }
        plan.fft.process(&mut plan.frame_buf);

        // Resize the magnitude spectrum back to fixed `n_freqs`: truncate or zero-pad (as
        // OpenUtau).
        let usable = (plan.n_fft / 2 + 1).min(n_freqs);
        for k in 0..usable {
            let c = plan.frame_buf[k];
            mag_matrix[[k, frame]] = (c.re * c.re + c.im * c.im).sqrt() * plan.bin_scale;
        }
        shift_plans.insert(n_fft, plan);
    }

    // Stage 3: fixed mel basis projection + log compression.
    let mel: Vec<f32> = mel_fb_matrix
        .dot(&mag_matrix)
        .into_iter()
        .map(dynamic_range_compression_ln)
        .collect();
    Ok(mel)
}

/// Background prewarm result: None = not tried / in progress; Some(Ok) = ready; Some(Err) =
/// failed. Non-blocking basis of `is_available()`.
static PREWARM: OnceLock<Mutex<Option<Result<(), String>>>> = OnceLock::new();
static PREWARM_STARTED: AtomicBool = AtomicBool::new(false);
static LOGGED_UNAVAILABLE: AtomicBool = AtomicBool::new(false);

thread_local! {
    static TLS_SESSION: RefCell<Option<Result<NsfHifiganOnnx, String>>> = const { RefCell::new(None) };
}

/// Writes the result of `load()` into the thread-local cache slot; a transient failure (lease
/// busy) is not cached: epoch invalidation clears only Ok entries, so a cached Busy would leave
/// the thread without a session forever. On `Err` the cache stays empty and the next call retries.
fn load_into_tls_cache(slot: &mut Option<Result<NsfHifiganOnnx, String>>) -> Result<(), String> {
    match NsfHifiganOnnx::load() {
        Ok(session) => {
            *slot = Some(Ok(session));
            Ok(())
        }
        Err(error @ crate::vocoder_ort_session::SessionBuildError::Busy { .. }) => {
            log::info!(
                "[nsf_hifigan] session build deferred (a diagnostic is running); the per-thread cache stays empty and retries"
            );
            Err(error.to_string())
        }
        Err(crate::vocoder_ort_session::SessionBuildError::Failed(error)) => {
            *slot = Some(Err(error.clone()));
            Err(error)
        }
    }
}

/// Starts a background session prewarm idempotently; never blocks the caller. Called explicitly
/// by app startup; `is_available()` only reads the result. A build can take seconds (DirectML
/// first inference 1.5 s+), so it must never run on the UI thread / frontend init commands /
/// engine worker / snapshot building.
pub fn ensure_background_prewarm() {
    if PREWARM_STARTED.swap(true, Ordering::AcqRel) {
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
            match crate::vocoder_ort_session::prewarm_verdict(res) {
                Some(verdict) => {
                    *PREWARM.get_or_init(|| Mutex::new(None)).lock_or_recover() = Some(verdict);
                }
                None => PREWARM_STARTED.store(false, Ordering::Release),
            }
        });
}

/// Error message once the model is definitively unavailable ("not tried yet" does not count).
fn confirmed_unavailable() -> Option<String> {
    let guard = PREWARM.get_or_init(|| Mutex::new(None)).lock_or_recover();
    match guard.as_ref() {
        Some(Err(e)) => Some(e.clone()),
        _ => None,
    }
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
    match confirmed_unavailable() {
        Some(e) => {
            let debug = crate::log_policy::probes_enabled();
            if debug && !LOGGED_UNAVAILABLE.swap(true, Ordering::Relaxed) {
                log::warn!("nsf_hifigan_onnx: unavailable: {e}");
            }
            false
        }
        None => {
            if model_files_present() {
                return true;
            }
            if !LOGGED_UNAVAILABLE.swap(true, Ordering::Relaxed) {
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
    confirmed_unavailable()
}

pub fn ep_choice() -> String {
    std::env::var("HIFISHIFTER_ORT_EP")
        .ok()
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
    let providers = if ensure_ort_init().is_ok() {
        Some(crate::vocoder_ort_session::diagnose_available_providers())
    } else {
        None
    };

    let onnx_version = Some(format!("ort {}", env!("CARGO_PKG_VERSION")));

    // Gather GPU diagnostic
    let gpu_diagnostic = if ensure_ort_init().is_ok() {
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

// -- chunked-inference environment variable helpers (task 2.5) --

/// `HIFISHIFTER_ONNX_CHUNK_SEC`: max chunk duration (seconds, default 10.0) of the mel-stretch
/// (rate != 1) path only; it chunks in the PCM domain
/// ([`crate::renderer::hifigan::HiFiGanRenderer::render_mel_stretch_with_formant`]). The main
/// path (rate = 1) uses the mel-frame-domain [`chunk_max_frames`] and is unrelated.
pub fn env_chunk_sec() -> f64 {
    std::env::var("HIFISHIFTER_ONNX_CHUNK_SEC")
        .ok()
        .and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(10.0)
}

/// `HIFISHIFTER_ONNX_OVERLAP_SEC`: neighbor-chunk overlap (seconds, default 0.1) of the
/// mel-stretch path only, like [`env_chunk_sec`]. The main path uses
/// `HIFISHIFTER_ONNX_OVERLAP_FRAMES` (see [`chunk_overlap_frames`]).
pub fn env_overlap_sec() -> f64 {
    std::env::var("HIFISHIFTER_ONNX_OVERLAP_SEC")
        .ok()
        .and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or(0.1)
}

// -- frame-level chunking constants --

/// Default max mel frames per chunk: 512 frames (about 5.9 s @ hop=512, sr=44100). Measured
/// sweet spot between cold render and re-render after an edit; the size changes the output
/// (pipeline version bumped) and applies to HiFiGAN only, not HNSEP (see docs page).
/// Override with `HIFISHIFTER_ONNX_CHUNK_FRAMES`.
const CHUNK_MAX_FRAMES_DEFAULT: usize = 512;
/// The neural batch has a fixed bound; the whole mel is still computed at once, so total memory
/// is not constant.
const CHUNK_BATCH_MAX: usize = 4;

static CHUNK_MAX_FRAMES_OVERRIDE: OnceLock<usize> = OnceLock::new();

/// Max mel frames per chunk, overridable by `HIFISHIFTER_ONNX_CHUNK_FRAMES`; see
/// [`CHUNK_MAX_FRAMES_DEFAULT`] for the trade-off.
fn chunk_max_frames() -> usize {
    *CHUNK_MAX_FRAMES_OVERRIDE.get_or_init(|| {
        std::env::var("HIFISHIFTER_ONNX_CHUNK_FRAMES")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .filter(|v| *v > 0)
            .unwrap_or(CHUNK_MAX_FRAMES_DEFAULT)
    })
}

/// Default mel frames of neighbor-chunk overlap (about 0.37 s @ hop=512, sr=44100). The overlap
/// buries the phase/transient discontinuity at chunk seams in a cross-fade (see docs page).
/// Override with `HIFISHIFTER_ONNX_OVERLAP_FRAMES`; 0 restores the old hard concatenation.
const CHUNK_OVERLAP_FRAMES_DEFAULT: usize = 32;

static CHUNK_OVERLAP_FRAMES_OVERRIDE: OnceLock<usize> = OnceLock::new();

/// Mel frames of neighbor-chunk overlap, overridable by `HIFISHIFTER_ONNX_OVERLAP_FRAMES`.
fn chunk_overlap_frames() -> usize {
    *CHUNK_OVERLAP_FRAMES_OVERRIDE.get_or_init(|| {
        std::env::var("HIFISHIFTER_ONNX_OVERLAP_FRAMES")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(CHUNK_OVERLAP_FRAMES_DEFAULT)
    })
}

/// Converts the mel frame interval `[mel_lo, mel_hi)` to an absolute time window (seconds).
/// `mel_frame * hop / model_sr` is the model-domain timeline; callers multiply by their output
/// rate, so model-domain sample counts are never added to output-domain frame numbers.
fn chunk_time_span(start_sec: f64, hop_sec: f64, mel_lo: usize, mel_hi: usize) -> (f64, f64) {
    (
        start_sec + mel_lo as f64 * hop_sec,
        start_sec + mel_hi as f64 * hop_sec,
    )
}

/// Accumulates a chunk's raw waveform into the output with a window (no overwrite). The window
/// is a trapezoid: the first `overlap*hop` samples fade in (not for the first chunk), the last
/// fade out (not for the last chunk), constant 1 in between. Neighbor weights are strictly
/// complementary (see [`crate::seam::chunk_window`]), so normalization rebuilds the seam exactly.
fn accumulate_chunk(
    out: &mut [f32],
    wsum: &mut [f32],
    win: &mut Vec<f32>,
    lo: usize,
    hi: usize,
    frames: usize,
    overlap: usize,
    hop: usize,
    wf: &[f32],
) {
    let core_len = (hi - lo) * hop;
    let ramp = overlap * hop;
    let fade_in = if lo == 0 { 0 } else { ramp };
    let fade_out = if hi >= frames { 0 } else { ramp };
    crate::seam::chunk_window(
        core_len,
        fade_in,
        fade_out,
        crate::seam::FadeShape::EqualPower,
        win,
    );
    crate::seam::overlap_add(out, wsum, lo * hop, wf, win);
}

/// Assembles chunks into the output right after a fixed number of them were looked up in the
/// cache / inferred, never holding input and output copies of all chunks at once. A corrupt
/// cache entry is a miss and is recomputed; new inference output must be complete and finite,
/// and a failure never writes a success cache entry.
///
/// Chunks advance by `step = chunk_frames - overlap_frames` and neighbors overlap by
/// `overlap_frames`; each is accumulated with the [`accumulate_chunk`] window and normalized by
/// the weight sum. `overlap_frames == 0` equals the old direct overwrite sample for sample. The
/// cache holds raw (unwindowed) chunk output, so the cross-fade is decoupled from the cache
/// (`cache_identity()` still mixes in the overlap length). The assembler only reads the
/// waveforms, hence `Arc<Vec<f32>>`: a cache hit is zero-copy.
fn assemble_bounded_chunks(
    frames: usize,
    hop: usize,
    chunk_frames: usize,
    overlap_frames: usize,
    batch_max: usize,
    mut get: impl FnMut(usize, usize) -> Option<Arc<Vec<f32>>>,
    mut infer: impl FnMut(&[(usize, usize)]) -> Result<Vec<Vec<f32>>, String>,
    mut put: impl FnMut(usize, usize, Arc<Vec<f32>>),
) -> Result<Vec<f32>, String> {
    if hop == 0 || chunk_frames == 0 || batch_max == 0 {
        return Err("invalid HiFiGAN chunk geometry".into());
    }
    // The overlap must be strictly smaller than the chunk length, or the step is 0 -> endless loop.
    let overlap = overlap_frames.min(chunk_frames - 1);
    let step = (chunk_frames - overlap).max(1);

    let samples = frames
        .checked_mul(hop)
        .ok_or("HiFiGAN output length overflow")?;
    let mut out = vec![0_f32; samples];
    let mut wsum = vec![0_f32; samples];
    let mut win: Vec<f32> = Vec::with_capacity(chunk_frames * hop);
    let mut offset = 0;
    let mut completed = 0;
    let total = frames.div_ceil(step);
    while offset < frames {
        let mut missing = Vec::with_capacity(batch_max);
        for _ in 0..batch_max {
            if offset >= frames {
                break;
            }
            let end = offset.saturating_add(chunk_frames).min(frames);
            let expected = (end - offset) * hop;
            // `as_slice` auto-derefs through Arc -> Vec to the slice; unambiguous.
            if let Some(cached) = get(offset, end).filter(|wf| {
                wf.as_slice().len() == expected && wf.as_slice().iter().all(|v| v.is_finite())
            }) {
                accumulate_chunk(
                    &mut out,
                    &mut wsum,
                    &mut win,
                    offset,
                    end,
                    frames,
                    overlap,
                    hop,
                    cached.as_slice(),
                );
                completed += 1;
            } else {
                missing.push((offset, end));
            }
            offset += step;
        }
        if !missing.is_empty() {
            let outputs = infer(&missing)?;
            if outputs.len() != missing.len() {
                return Err("HiFiGAN batch output count mismatch".into());
            }
            // Validate the whole batch before writing the cache; never publish half of a failed
            // batch.
            if outputs.iter().zip(&missing).any(|(wf, (start, end))| {
                wf.len() != (end - start) * hop || wf.iter().any(|v| !v.is_finite())
            }) {
                return Err("invalid HiFiGAN chunk output".into());
            }
            for ((start, end), wf) in missing.into_iter().zip(outputs) {
                accumulate_chunk(
                    &mut out, &mut wsum, &mut win, start, end, frames, overlap, hop, &wf,
                );
                put(start, end, Arc::new(wf));
                completed += 1;
            }
        }
        // Chunk progress is reported within this unit (true stereo: one channel); only the caller
        // knows the fan-out, and folding to clip progress is `ClipUnitGuard`'s job (see the
        // `renderer::progress` header).
        crate::renderer::progress::report_unit_progress_current(
            completed as f64 / total.max(1) as f64,
        );
    }
    // Normalize by the weight sum. The core regions cover everything without holes (`step <=
    // chunk_frames`), so `wsum` is about 1 except at the unpaired ends; this also absorbs
    // floating-point error.
    crate::seam::normalize_by_wsum(&mut out, &wsum);
    Ok(out)
}

// -- frame-level chunked inference --

/// Optimized chunked inference for long audio: the full mel is extracted once, chunks are
/// inferred by frame slices and assembled in frame order with overlap and an equal-power
/// cross-fade (see [`assemble_bounded_chunks`] and [`accumulate_chunk`]); a chunk-level cache
/// callback re-renders only dirty chunks.
///
/// `chunk_cache_get(mel_start, mel_end, chunk_start_sec, chunk_end_sec)` returns the cached
/// mono PCM on a hit; `chunk_cache_put(...)` stores a waveform. The cache holds raw chunk
/// output and shares it through `Arc`. Frame indices are 0-based mel frames relative to the
/// start of `mono_pcm`. The time window is passed to callbacks in seconds on purpose: mel
/// frames are model-domain (hop/model_sr) while caller keys use output-rate frames, so a caller
/// converting `mel_start * 512` itself would misalign by `sr/44100` at non-44.1k rates (a real
/// bug). Details: docs page.
pub fn infer_pitch_edit_chunked_optimized(
    mono_pcm: &[f32],
    sample_rate: u32,
    start_sec: f64,
    midi_at_time: impl Fn(f64) -> f64 + Clone,
    formant_shift_at_time: impl Fn(f64) -> f32 + Clone,
    chunk_cache_get: &dyn Fn(usize, usize, f64, f64) -> Option<Arc<Vec<f32>>>,
    chunk_cache_put: &dyn Fn(usize, usize, f64, f64, Arc<Vec<f32>>),
) -> Result<Vec<f32>, String> {
    if mono_pcm.is_empty() {
        return Ok(vec![]);
    }
    // Non-blocking availability check: the real session build happens via TLS_SESSION below, on
    // demand on the calling thread, never synchronously on UI/command/snapshot paths.
    if !is_available() {
        return Err("nsf_hifigan: model unavailable".to_string());
    }

    TLS_SESSION.with(|cell| {
        let mut opt = cell.borrow_mut();

        let current_epoch = SESSION_EPOCH.load(std::sync::atomic::Ordering::SeqCst);
        if let Some(Ok(ref sess)) = *opt {
            if sess.epoch != current_epoch {
                *opt = None;
            }
        }

        if opt.is_none() {
            load_into_tls_cache(&mut opt)?;
        }
        let sess = opt
            .as_mut()
            .expect("TLS_SESSION just initialized")
            .as_mut()
            .map_err(|e| e.clone())?;

        let model_sr = sess.cfg.sampling_rate;
        let hop = sess.cfg.hop_size;

        // 1. Resample to the model rate and extract the full mel. Formant (gender) acts at mel
        // extraction (scaled analysis window), so compute the frame count first, sample the
        // per-frame keyShift, then extract; the frame count does not depend on keyShift.
        let mel_full = {
            let mut resample_buf = std::mem::take(&mut sess.audio_resample_buf);
            let model_audio: &[f32] = if sample_rate == model_sr {
                mono_pcm
            } else {
                linear_resample_mono_into(mono_pcm, sample_rate, model_sr, &mut resample_buf);
                &resample_buf
            };

            let frame_count = mel_frame_count(model_audio.len(), hop);
            let hop_sec = (hop as f64) / (model_sr.max(1) as f64);
            let shifts =
                formant_shifts_for_frames(&formant_shift_at_time, start_sec, hop_sec, frame_count);
            let mel = extract_mel_with_shifts(sess, model_audio, &shifts);
            sess.audio_resample_buf = resample_buf;
            mel
        }?;

        let t = mel_full.len() / sess.cfg.num_mels;
        if t == 0 {
            return Ok(vec![0.0; mono_pcm.len()]);
        }

        // 2. Build F0.
        let hop_sec = (hop as f64) / (model_sr.max(1) as f64);
        let f0_full: Vec<f32> = (0..t)
            .map(|i| {
                let abs_t = start_sec + (i as f64) * hop_sec;
                midi_to_hz(midi_at_time(abs_t))
            })
            .collect();

        // 3. Formant shift already took effect at mel extraction in step 1
        // (mel_from_audio_shifted).

        // 4. At most four chunks per batch; keep the existing mel grid / tail chunk length and do
        // not zero-pad across different lengths (that would change model semantics). Output length
        // = real reconstructed length (t*hop); tail alignment (with ramp) is done in step 5, since
        // initializing to the input length here would pre-create a content/zero gap.
        let out = assemble_bounded_chunks(
            t,
            hop,
            chunk_max_frames(),
            chunk_overlap_frames(),
            CHUNK_BATCH_MAX,
            |fi, end| {
                let (c0, c1) = chunk_time_span(start_sec, hop_sec, fi, end);
                chunk_cache_get(fi, end, c0, c1)
            },
            |ranges| {
                let batch_items: Vec<(Vec<f32>, Vec<f32>, usize)> = ranges
                    .iter()
                    .map(|&(fi, chunk_end)| {
                        let chunk_t = chunk_end - fi;
                        let mut mel_seg = vec![0.0f32; sess.cfg.num_mels * chunk_t];
                        for m in 0..sess.cfg.num_mels {
                            let src = &mel_full[m * t + fi..m * t + chunk_end];
                            let dst = &mut mel_seg[m * chunk_t..(m + 1) * chunk_t];
                            dst.copy_from_slice(src);
                        }
                        let f0_seg = f0_full[fi..chunk_end].to_vec();
                        (mel_seg, f0_seg, chunk_t)
                    })
                    .collect();
                let began = std::time::Instant::now();
                let results = sess.run_model_batch(&batch_items)?;
                debug_eprintln!(
                    "[nsf_hifigan] bounded_batch={}ms chunks={}",
                    began.elapsed().as_millis(),
                    results.len()
                );
                Ok(results)
            },
            |fi, end, wf| {
                let (c0, c1) = chunk_time_span(start_sec, hop_sec, fi, end);
                chunk_cache_put(fi, end, c0, c1, wf)
            },
        )?;

        // 5. Resample back to the original rate.
        let mut out = if model_sr == sample_rate {
            out
        } else {
            linear_resample_mono(&out, model_sr, sample_rate)
        };

        // Align to the input length. The mel tail-window loss (content shorter than one hop has no
        // frame) leaves 1-2 model hops less than the input; a bare resize would leave a one-frame
        // hard cut at the content/zero boundary (a tail click while the fade gain is still near 1,
        // same root cause as the mel stretch path). Fix: a ~2-hop linear tail ramp to 0.
        let target = mono_pcm.len();
        let ramp_samples = tail_ramp_samples(hop, model_sr, sample_rate);
        smooth_tail_then_align(&mut out, target, ramp_samples);

        Ok(out)
    })
}

// -- mel formant shift (gender / PitchAdjustableMelSpectrogram) --

/// Frame count of the mel matrix (independent of keyShift): reflect pad adds `win - hop`
/// samples, so `frames = 1 + (n - hop) / hop`. For `n < hop` one frame is returned (same as the
/// empty-audio branch of `mel_from_audio_fast`, keeping one frame-count contract).
pub fn mel_frame_count(n: usize, hop: usize) -> usize {
    if hop == 0 {
        return 1;
    }
    if n < hop {
        return 1;
    }
    1 + (n - hop) / hop
}

/// Samples the formant-shift curve (cents) per frame and converts it to keyShift (semitones),
/// `keyShift = +cents / 100`, same sign (easy to get backwards): the mel basis is built at the
/// original `n_fft` while `n_fft_new = round(n_fft * 2^(k/12))`, so content at `f` is read as
/// `f * 2^(k/12)`; `k = +12` puts it at `2f`, i.e. the formant moves up, matching
/// `formant_shift_cents` (positive = up). The result is quantized by [`quantize_key_shift`] to
/// bound the FFT plans.
pub fn formant_shifts_for_frames(
    formant_shift_at_time: &(impl Fn(f64) -> f32 + ?Sized),
    start_sec: f64,
    hop_sec: f64,
    frames: usize,
) -> Vec<f32> {
    (0..frames)
        .map(|i| {
            let abs_t = start_sec + (i as f64) * hop_sec;
            // Pin out-of-range values at the conversion entry: project files are external input
            // (JSON allows 1e9), and an extreme keyShift would degrade the analysis window to the
            // `shift_n_fft` floor (bin_scale amplified hundreds of times) and silently produce
            // garbage mel. Non-finite values are zeroed by [`quantize_key_shift`].
            quantize_key_shift(
                formant_shift_at_time(abs_t)
                    .clamp(-FORMANT_SHIFT_CENTS_LIMIT, FORMANT_SHIFT_CENTS_LIMIT)
                    / 100.0,
            )
        })
        .collect()
}

/// Uses per-frame analysis when there is a keyShift, otherwise the existing fixed-length fast
/// path: `mel_from_audio_fast` is the sole zero-offset reference, so projects without a formant
/// curve render sample-exact as before. Threshold unchanged (0.5 cents).
pub fn extract_mel_with_shifts(
    sess: &mut NsfHifiganOnnx,
    audio: &[f32],
    shifts: &[f32],
) -> Result<Vec<f32>, String> {
    // shifts are quantized: any non-zero frame forces the per-frame path.
    let has_shift = shifts.iter().any(|&s| s != 0.0);
    if !has_shift {
        return sess.mel_from_audio_fast(audio);
    }
    sess.mel_from_audio_shifted(audio, shifts)
}

// -- mel time-axis linear interpolation + HiFiGAN inference (mel stretch scheme) --

/// Linear interpolation of a mel matrix along time. Input `mel` is row-major `[n_mels * t_in]`
/// (n_mels rows, t_in columns); output is row-major `[n_mels * t_out]`; a copy of the input when
/// `t_in == t_out`.
fn interpolate_mel_time(mel: &[f32], n_mels: usize, t_in: usize, t_out: usize) -> Vec<f32> {
    if t_in == t_out {
        return mel.to_vec();
    }
    if t_in == 0 || t_out == 0 {
        return vec![0.0f32; n_mels * t_out];
    }

    let mut out = Vec::with_capacity(n_mels * t_out);
    let scale = if t_out <= 1 {
        0.0
    } else {
        (t_in as f64 - 1.0) / (t_out as f64 - 1.0)
    };

    for m in 0..n_mels {
        let src_row = m * t_in;
        for j in 0..t_out {
            let t_src = (j as f64) * scale;
            let i0 = t_src.floor() as usize;
            let i1 = (i0 + 1).min(t_in - 1);
            let frac = (t_src - i0 as f64) as f32;
            let a = mel[src_row + i0];
            let b = mel[src_row + i1];
            out.push(a + (b - a) * frac);
        }
    }
    out
}

impl NsfHifiganOnnx {
    /// Extracts mel from raw PCM, interpolates it along time to the target length, builds F0 and
    /// infers the waveform; time stretching happens in the mel domain, so the PCM needs no prior
    /// stretch.
    ///
    /// - `audio_mono`: raw PCM at the source rate (unstretched)
    /// - `sample_rate`: PCM sample rate
    /// - `playback_rate`: > 1.0 faster/shorter, < 1.0 slower/longer
    /// - `start_sec`: start second of this segment on the timeline (stretched coordinates)
    /// - `midi_at_time`: callback from absolute timeline seconds to the target MIDI value
    pub fn infer_from_audio_and_midi_mel_stretch(
        &mut self,
        audio_mono: &[f32],
        sample_rate: u32,
        playback_rate: f64,
        start_sec: f64,
        midi_at_time: impl Fn(f64) -> f64,
        formant_shift_at_time: impl Fn(f64) -> f32,
    ) -> Result<Vec<f32>, String> {
        let model_sr = self.cfg.sampling_rate;

        // 1. Resample to the model rate and extract mel [n_mels, T_orig]. Formant acts at mel
        // extraction, so keyShift is sampled per source frame first; the curve is queried on the
        // source PCM timeline (`start_sec` is the segment start there; stretching follows).
        let hop_sec_src = (self.cfg.hop_size as f64) / (model_sr.max(1) as f64);
        let mel_orig = {
            let mut resample_buf = std::mem::take(&mut self.audio_resample_buf);
            let model_audio: &[f32] = if sample_rate == model_sr {
                audio_mono
            } else {
                linear_resample_mono_into(audio_mono, sample_rate, model_sr, &mut resample_buf);
                &resample_buf
            };
            let frame_count = mel_frame_count(model_audio.len(), self.cfg.hop_size);
            let shifts = formant_shifts_for_frames(
                &formant_shift_at_time,
                start_sec,
                hop_sec_src,
                frame_count,
            );
            let mel = extract_mel_with_shifts(self, model_audio, &shifts);
            self.audio_resample_buf = resample_buf;
            mel?
        };
        let t_orig = mel_orig.len() / self.cfg.num_mels;
        if t_orig == 0 {
            // Target PCM length after stretching.
            let target_len = ((audio_mono.len() as f64) / playback_rate).round().max(0.0) as usize;
            return Ok(vec![0.0; target_len]);
        }

        // 2. Target frame count after stretching: T_new = T_orig / playback_rate.
        let t_new = ((t_orig as f64) / playback_rate).round().max(1.0) as usize;

        // 3. Linear mel time interpolation [n_mels, T_orig] -> [n_mels, T_new].
        let mel_stretched = if (playback_rate - 1.0).abs() <= 1e-6 {
            mel_orig
        } else {
            interpolate_mel_time(&mel_orig, self.cfg.num_mels, t_orig, t_new)
        };

        // 4. Formant shift already took effect in step 1; stretch and formant are orthogonal axes.

        // 5. Build F0 [T_new], queried directly by timeline coordinates (pitch_edit / clip_midi
        // are already aligned to the timeline).
        let hop_sec = hop_sec_src;
        let f0: Vec<f32> = (0..t_new)
            .map(|i| {
                let abs_t = start_sec + (i as f64) * hop_sec;
                midi_to_hz(midi_at_time(abs_t))
            })
            .collect();

        // 6. Segmented inference (reusing the env-var controlled segment logic).
        let seg_frames = Self::env_usize("HIFISHIFTER_NSF_HIFIGAN_SEGMENT_FRAMES").unwrap_or(0);
        // The default overlap shares its source with the main path (`chunk_overlap_frames()`);
        // separate numbers once drifted ("main path fixed, stretch path still noisy").
        let overlap_frames = Self::env_usize("HIFISHIFTER_NSF_HIFIGAN_OVERLAP_FRAMES")
            .unwrap_or_else(chunk_overlap_frames);

        let y_vec: Vec<f32> = if seg_frames >= 16 && t_new > seg_frames {
            let overlap_frames = overlap_frames.min(seg_frames.saturating_sub(1));
            let step = seg_frames.saturating_sub(overlap_frames).max(1);

            let expected_total = t_new.saturating_mul(self.cfg.hop_size).max(1);
            let mut out = vec![0.0f32; expected_total];
            let mut wsum = vec![0.0f32; expected_total];
            let mut win: Vec<f32> = Vec::new();

            let mut s = 0usize;
            while s < t_new {
                let end = (s + seg_frames).min(t_new);
                let seg_t = end.saturating_sub(s).max(1);

                let mut mel_seg = vec![0.0f32; self.cfg.num_mels * seg_t];
                for m in 0..self.cfg.num_mels {
                    let src = &mel_stretched[m * t_new + s..m * t_new + end];
                    let dst = &mut mel_seg[m * seg_t..(m + 1) * seg_t];
                    dst.copy_from_slice(src);
                }
                let f0_seg = f0[s..end].to_vec();

                let y_seg = self.run_model(mel_seg, f0_seg, seg_t)?;
                let seg_expected = seg_t.saturating_mul(self.cfg.hop_size).max(1);
                let seg_samples = y_seg.len().min(seg_expected);

                // Same window and accumulation as the main path (`crate::seam`): equal-power window
                // normalized by the weight sum.
                let base = s.saturating_mul(self.cfg.hop_size);
                let ramp = overlap_frames.saturating_mul(self.cfg.hop_size);
                let fade_in = if s == 0 { 0 } else { ramp };
                let fade_out = if end >= t_new { 0 } else { ramp };
                crate::seam::chunk_window(
                    seg_samples,
                    fade_in,
                    fade_out,
                    crate::seam::FadeShape::EqualPower,
                    &mut win,
                );
                crate::seam::overlap_add(&mut out, &mut wsum, base, &y_seg[..seg_samples], &win);

                if end >= t_new {
                    break;
                }
                s += step;
            }

            crate::seam::normalize_by_wsum(&mut out, &wsum);
            out
        } else {
            self.run_model(mel_stretched, f0, t_new)?
        };

        // 7. Resample back to the original rate.
        let mut out = if model_sr == sample_rate {
            y_vec
        } else {
            linear_resample_mono(&y_vec, model_sr, sample_rate)
        };

        // 8. Align to the stretched target length. The mel tail-window loss and frame rounding
        // leave the output 1-2 model hops (~10 ms) short; a bare resize leaves a one-frame hard cut
        // at the content/zero boundary (a tail click while the fade gain is near 1; specific to the
        // HiFiGAN mel stretch). Fix: a ~2-hop linear tail ramp to 0, so later pads/truncates cut
        // at ~0.
        let target_len = ((audio_mono.len() as f64) / playback_rate).round().max(0.0) as usize;
        let ramp_samples = tail_ramp_samples(self.cfg.hop_size, model_sr, sample_rate);
        smooth_tail_then_align(&mut out, target_len, ramp_samples);
        Ok(out)
    }
}

/// Twice the model hop at the target rate: length of the linear tail ramp of the reconstructed
/// content (covers the mel tail-window loss + frame rounding).
fn tail_ramp_samples(hop: usize, model_sr: u32, out_sr: u32) -> usize {
    let hop_out = (hop as u64)
        .saturating_mul(out_sr.max(1) as u64)
        .div_ceil(model_sr.max(1) as u64) as usize;
    hop_out.saturating_mul(2)
}

/// Aligns the output length to `target_len` with a linear ramp (about 0 at the boundary) at the
/// content/zero-or-truncate boundary, avoiding a hard cut while the fade gain is still large.
fn smooth_tail_then_align(out: &mut Vec<f32>, target_len: usize, ramp: usize) {
    if out.len() > target_len {
        // Before truncating: ramp [target-ramp, target) linearly to ~0 so the cut lands inside it.
        let start = target_len.saturating_sub(ramp);
        let n = target_len.saturating_sub(start);
        if n >= 2 {
            for i in start..target_len {
                let k = (target_len - i) as f32 / n as f32;
                out[i] *= k;
            }
        }
        out.truncate(target_len);
    } else if out.len() < target_len {
        // Before zero-padding: ramp [len-ramp, len) to ~0 so the padding starts at ~0.
        let start = out.len().saturating_sub(ramp);
        let n = out.len().saturating_sub(start);
        if n >= 2 {
            for i in start..out.len() {
                let k = (out.len() - i) as f32 / n as f32;
                out[i] *= k;
            }
        }
        out.resize(target_len, 0.0);
    }
}

/// Single mel stretch inference entry (thread-local session); additionally takes
/// `playback_rate` and stretches time in the mel domain.
pub fn infer_pitch_edit_mono_mel_stretch(
    audio_mono: &[f32],
    sample_rate: u32,
    playback_rate: f64,
    start_sec: f64,
    midi_at_time: impl Fn(f64) -> f64,
    formant_shift_at_time: impl Fn(f64) -> f32,
) -> Result<Vec<f32>, String> {
    // Non-blocking availability check: the real session build happens via TLS_SESSION below, on
    // demand on the calling thread, never synchronously on UI/command/snapshot paths.
    if !is_available() {
        return Err("nsf_hifigan: model unavailable".to_string());
    }

    TLS_SESSION.with(|cell| {
        let mut opt = cell.borrow_mut();

        // The epoch must be checked: `update_ort_ep` (device switch in the UI) invalidates TLS
        // caches through `SESSION_EPOCH`; without it long-lived render threads keep the old session
        // forever (switch silently ineffective, old EP resources not released). Same check as
        // `infer_pitch_edit_chunked_optimized`.
        let current_epoch = SESSION_EPOCH.load(std::sync::atomic::Ordering::SeqCst);
        if let Some(Ok(ref sess)) = *opt {
            if sess.epoch != current_epoch {
                *opt = None;
            }
        }

        if opt.is_none() {
            load_into_tls_cache(&mut opt)?;
        }
        let sess = opt
            .as_mut()
            .expect("TLS_SESSION just initialized")
            .as_mut()
            .map_err(|e| e.clone())?;

        sess.infer_from_audio_and_midi_mel_stretch(
            audio_mono,
            sample_rate,
            playback_rate,
            start_sec,
            midi_at_time,
            formant_shift_at_time,
        )
    })
}

/// Chunked mel stretch inference: long clips call [`infer_pitch_edit_mono_mel_stretch`] per
/// chunk, neighbors joined with an equal-power crossfade.
pub fn infer_pitch_edit_chunked_mel_stretch(
    mono_pcm: &[f32],
    sample_rate: u32,
    playback_rate: f64,
    start_sec: f64,
    midi_at_time: impl Fn(f64) -> f64 + Clone,
    formant_shift_at_time: impl Fn(f64) -> f32 + Clone,
    chunk_sec: f64,
    overlap_sec: f64,
) -> Result<Vec<f32>, String> {
    if mono_pcm.is_empty() {
        return Ok(vec![]);
    }

    let sr = sample_rate.max(1) as f64;
    let total_samples = mono_pcm.len();
    // chunk_samples is based on the (unstretched) source PCM length.
    let chunk_samples = ((chunk_sec * sr * playback_rate).round() as usize).max(1);
    // overlap_samples is also source-PCM based.
    let overlap_samples =
        ((overlap_sec * sr * playback_rate).round() as usize).min(chunk_samples.saturating_sub(1));

    // Total target length after stretching.
    let target_total = ((total_samples as f64) / playback_rate).round().max(0.0) as usize;

    // Single-chunk case.
    if total_samples <= chunk_samples {
        return infer_pitch_edit_mono_mel_stretch(
            mono_pcm,
            sample_rate,
            playback_rate,
            start_sec,
            midi_at_time,
            formant_shift_at_time,
        );
    }

    // Multi-chunk case: split by source PCM, mel-stretch each chunk independently, then join.
    let mut out = vec![0.0f32; target_total];
    let step = chunk_samples.saturating_sub(overlap_samples).max(1);

    let mut chunk_start = 0usize;
    // Only one bit is needed ("does a previous chunk exist"): the crossfade reads old content
    // straight from `out`, so storing the previous waveform would be a wasted copy.
    let mut have_prev_chunk = false;

    loop {
        let chunk_end = (chunk_start + chunk_samples).min(total_samples);
        let chunk_pcm = &mono_pcm[chunk_start..chunk_end];

        // Start time of this chunk on the timeline.
        let chunk_start_sec = start_sec + (chunk_start as f64) / sr / playback_rate;

        let chunk_result = infer_pitch_edit_mono_mel_stretch(
            chunk_pcm,
            sample_rate,
            playback_rate,
            chunk_start_sec,
            midi_at_time.clone(),
            formant_shift_at_time.clone(),
        )?;

        // Start position of this chunk in the output.
        let out_start = ((chunk_start as f64) / playback_rate).round() as usize;
        let chunk_len = chunk_result.len();

        // Output samples of the overlap region.
        let overlap_out_samples = ((overlap_samples as f64) / playback_rate).round() as usize;

        if have_prev_chunk {
            // Crossfade region.
            let xfade_len = overlap_out_samples.min(chunk_len);

            for i in 0..xfade_len {
                let t = (i as f64 + 0.5) / (xfade_len as f64).max(1.0);
                let angle = t * std::f64::consts::FRAC_PI_2;
                let w_curr = angle.sin() as f32;
                let w_prev = angle.cos() as f32;

                let out_idx = out_start + i;
                if out_idx >= target_total {
                    break;
                }
                let prev_val = out[out_idx];
                let curr_val = chunk_result.get(i).copied().unwrap_or(0.0);
                out[out_idx] = prev_val * w_prev + curr_val * w_curr;
            }

            // Part after the crossfade.
            for i in xfade_len..chunk_len {
                let out_idx = out_start + i;
                if out_idx >= target_total {
                    break;
                }
                out[out_idx] = chunk_result.get(i).copied().unwrap_or(0.0);
            }

            have_prev_chunk = true;
        } else {
            // First chunk.
            for i in 0..chunk_len {
                let out_idx = out_start + i;
                if out_idx >= target_total {
                    break;
                }
                out[out_idx] = chunk_result.get(i).copied().unwrap_or(0.0);
            }
            have_prev_chunk = true;
        }

        if chunk_end >= total_samples {
            break;
        }
        chunk_start += step;
    }

    Ok(out)
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BenchmarkResults {
    pub cpu_median_ms: f64,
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

    let rtf = audio_sec / (median / 1000.0);
    log::warn!("[benchmark] GPU({ep}): median={median:.1}ms rtf={rtf:.3}x runs={times:?}");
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
    ensure_ort_init()?;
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
    ensure_ort_init()?;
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
    let cpu_rt_factor = audio_sec / (cpu_median / 1000.0);
    log::debug!(
        "[benchmark] $2: total={}ms runs={:?} median={cpu_median:.1}ms rtf={cpu_rt_factor:.3}x",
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
                        let rtf = audio_sec / (median / 1000.0);
                        dml_median = Some(median);
                        dml_rt_factor = Some(rtf);
                        // Measured to work: revoke this device's disable bookkeeping so renders can
                        // use it again without restarting the app.
                        crate::vocoder_ort_session::enable_directml(device);
                        log::debug!(
                            "[benchmark] $2(device={device_desc}): total={}ms runs={times:?} median={median:.1}ms rtf={rtf:.3}x",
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

#[cfg(test)]
mod tests;
