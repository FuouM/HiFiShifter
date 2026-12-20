//! FCPE ONNX pitch detection: supplies F0 for clip analysis in place of WORLD Harvest/DIO.
//! Availability queries are read-only; the app lifecycle prewarms explicitly and real analysis
//! loads the model on demand.

use crate::sync::MutexExt;
use num_complex::Complex32;
use ort::session::Session;
use ort::value::Tensor;
use ort::value::TensorElementType;
use rustfft::FftPlanner;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

/// FCPE model frequency range — must match the model's training parameters.
/// Source: HachiTune FCPEPitchDetector.h (open-ai-tuning/HachiTune)
/// f0ToCent(32.7) → centToF0 for 360-bin output layer.
pub const FCPE_F0_MIN_HZ: f64 = 32.7;
pub const FCPE_F0_MAX_HZ: f64 = 1975.5;

/// Precomputed cent table matching HachiTune FCPEPitchDetector::initCentTable().
/// centTable[i] = cent(32.7) + (cent(1975.5) - cent(32.7)) * i / (n_bins - 1)
static CENT_TABLE: OnceLock<Vec<f64>> = OnceLock::new();

fn get_cent_table(n_bins: usize) -> &'static [f64] {
    CENT_TABLE.get_or_init(|| {
        let n = n_bins.max(2);
        let cent_min = 1200.0 * (FCPE_F0_MIN_HZ / 10.0).log2();
        let cent_max = 1200.0 * (FCPE_F0_MAX_HZ / 10.0).log2();
        let span = cent_max - cent_min;
        (0..n)
            .map(|i| cent_min + span * (i as f64) / ((n - 1) as f64))
            .collect()
    })
}

/// Convert cent to Hz (matching HachiTune FCPEPitchDetector::centToF0).
fn cent_to_hz(cent: f64) -> f64 {
    10.0 * (2.0f64).powf(cent / 1200.0)
}

static ORT_INIT: OnceLock<Result<(), String>> = OnceLock::new();
static SHARED_SESSION: OnceLock<Mutex<Option<Arc<Mutex<Session>>>>> = OnceLock::new();
static LOGGED_UNAVAILABLE: AtomicBool = AtomicBool::new(false);

fn ensure_ort_init() -> Result<(), String> {
    crate::vocoder_ort_session::ensure_ort_backend();
    match ORT_INIT.get_or_init(|| {
        // commit() returns false if the global ORT environment was already
        // committed by another module — that's fine, the active environment
        // remains valid. We still need to ensure the OrtEnv is created.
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

fn debug_enabled() -> bool {
    crate::log_policy::probes_enabled()
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var(name)
        .ok()
        .map(|s| s.trim().trim_matches('"').to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

fn default_model_guess() -> Option<PathBuf> {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));

    let bundled = manifest
        .join("resources")
        .join("models")
        .join("fcpe")
        .join("fcpe.onnx");
    if bundled.is_file() {
        return Some(bundled);
    }

    // Dev-tree guard: the model still sits under the app crate's `resources/` (that is what
    // packaging ships). See the same note in `nsf_hifigan_onnx.rs`.
    let app_bundled = manifest.parent().map(|p| {
        p.join("src-tauri")
            .join("resources")
            .join("models")
            .join("fcpe")
            .join("fcpe.onnx")
    });
    if let Some(app_bundled) = app_bundled {
        if app_bundled.is_file() {
            return Some(app_bundled);
        }
    }

    let root_model = manifest.join("..").join("..").join("fcpe.onnx");
    if root_model.is_file() {
        return Some(root_model);
    }

    // Release/portable environment: the models live in a models/ directory next to the executable
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            let p = exe_dir.join("models").join("fcpe").join("fcpe.onnx");
            if p.is_file() {
                return Some(p);
            }
        }
    }

    None
}

fn resolve_model_path() -> Result<PathBuf, String> {
    if let Some(onnx) = env_path("HIFISHIFTER_FCPE_ONNX") {
        return Ok(onnx);
    }

    if let Some(onnx) = crate::fcpe_onnx_path().map(|p| p.to_path_buf()) {
        return Ok(onnx);
    }

    if let Some(dir) = env_path("HIFISHIFTER_FCPE_MODEL_DIR") {
        let p = dir.join("fcpe.onnx");
        if p.is_file() {
            return Ok(p);
        }
    }

    default_model_guess().ok_or_else(|| {
        "FCPE ONNX model not found. Set HIFISHIFTER_FCPE_ONNX or HIFISHIFTER_FCPE_MODEL_DIR."
            .to_string()
    })
}

fn build_session_with_ep(onnx_path: &Path) -> Result<Session, String> {
    let (session, _ep) = crate::vocoder_ort_session::build_ort_session(
        onnx_path,
        crate::vocoder_ort_session::OrtSessionRole::PitchDetector,
    )?;
    Ok(session)
}

fn get_or_init_shared_session(
) -> Result<Arc<Mutex<Session>>, crate::vocoder_ort_session::SessionBuildError> {
    let mutex = SHARED_SESSION.get_or_init(|| Mutex::new(None));
    // Fast path: an existing session is cloned and returned.
    if let Some(session) = mutex
        .lock()
        .map_err(|e| format!("SHARED_SESSION lock poisoned: {e}"))?
        .clone()
    {
        return Ok(session);
    }
    // Slow path: build inside the global build lock (serialized with Vocoder / HNSEP, so
    // concurrent D3D12 initialization cannot deadlock at the driver) and WITHOUT holding the
    // container lock: building takes seconds, and holding the container lock would freeze device
    // switching and shutdown cleanup. The global single-flight lock allows one session build
    // (create + smoke test together) at a time: DirectML device creation and first inference must
    // not run concurrently with other DML operations, or the driver hangs (see
    // ort_session::session_build_lock). A second arrival for the same module waits here and reuses
    // the result through the double check below, so one module is never built concurrently. A hang
    // is bounded by the smoke-test timeout: the holder keeps the lock for at most one
    // SMOKE_TEST_TIMEOUT (DirectML 10 s), then DirectML is disabled and waiters continue on CPU at
    // once. The wait is also bounded (20 s): a hung build no longer blocks the render thread
    // forever; on timeout it returns Err, the session load fails, that clip fails and the pass
    // continues.
    let _build_flight =
        crate::vocoder_ort_session::acquire_session_build_lock(std::time::Duration::from_secs(20))?;
    // Double check: another thread (async prewarm after a device switch) may have finished
    // building while waiting.
    if let Some(session) = mutex
        .lock()
        .map_err(|e| format!("SHARED_SESSION lock poisoned: {e}"))?
        .clone()
    {
        return Ok(session);
    }
    // The EP setting changed again during the build (user switching devices repeatedly): discard
    // the stale result and rebuild.
    for _ in 0..3 {
        let generation_before = crate::vocoder_ort_session::ep_settings_generation();
        ensure_ort_init()?;
        let onnx_path = resolve_model_path()?;
        let session = build_session_with_ep(&onnx_path)?;
        if crate::vocoder_ort_session::ep_settings_generation() != generation_before {
            log::warn!(
                "[fcpe] inference device changed during session build — rebuilding with the new EP"
            );
            continue;
        }
        let mut guard = mutex
            .lock()
            .map_err(|e| format!("SHARED_SESSION lock poisoned: {e}"))?;
        // Another thread (async prewarm after a device switch / a concurrent render thread) may
        // have finished building: reuse the existing session to avoid a needless swap and a
        // repeated smoke test.
        if let Some(existing) = guard.as_ref() {
            return Ok(existing.clone());
        }
        let arc = Arc::new(Mutex::new(session));
        *guard = Some(arc.clone());
        return Ok(arc);
    }
    Err("inference device kept changing during session build".into())
}

/// Drop the shared session to release GPU/CPU memory. Called on app exit.
pub fn drop_shared_session() {
    if let Some(mutex) = SHARED_SESSION.get() {
        for _ in 0..10 {
            if let Ok(mut guard) = mutex.try_lock() {
                *guard = None;
                log::error!("[fcpe] shared session dropped");
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        log::error!(
            "[fcpe] WARNING: could not acquire SHARED_SESSION lock at shutdown — giving up"
        );
    }
}

/// Reset the shared session so the next inference rebuilds it with the
/// current EP choice (e.g. after user switches from WebGPU to DirectML).
pub fn update_ort_ep(_choice: &str, _device_id: Option<i32>) {
    crate::vocoder_ort_session::set_runtime_ep_override(Some(_choice.to_string()));
    crate::vocoder_ort_session::set_runtime_dml_device_id(_device_id);
    if let Some(mutex) = SHARED_SESSION.get() {
        if let Ok(mut guard) = mutex.lock() {
            *guard = None;
        }
    }
    // Async prewarm: rebuild the session in the background with the new EP right away, moving the
    // seconds-long build off the pitch-analysis hot path. A test process must not leave stray
    // build threads (see `async_session_prewarm_enabled`).
    if !crate::vocoder_ort_session::async_session_prewarm_enabled() {
        return;
    }
    std::thread::Builder::new()
        .name("ort-session-prewarm-fcpe".into())
        .spawn(|| {
            if let Err(e) = get_or_init_shared_session() {
                log::warn!("[fcpe] session pre-warm failed: {e}");
            }
        })
        .ok();
}

/// Background prewarm result: None = not tried / in progress; Some(Ok) = ready; Some(Err) = failed.
/// The non-blocking basis of `is_available()`.
static PREWARM: OnceLock<Mutex<Option<Result<(), String>>>> = OnceLock::new();
static PREWARM_STARTED: AtomicBool = AtomicBool::new(false);

/// Idempotently starts one background session prewarm (never blocks the calling thread). Called
/// explicitly by the app startup flow; `is_available()` only reads the result and starts no
/// prewarm. Session construction can take seconds (the first GPU-EP inference is especially
/// slow) and must never happen on the UI thread / frontend init commands / the engine worker /
/// snapshot building, where it would block frontend init and all IPC.
pub fn ensure_background_prewarm() {
    if PREWARM_STARTED.swap(true, Ordering::AcqRel) {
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
            let res = get_or_init_shared_session().map(|_| ());
            // Not getting a lease is not a verdict (see `prewarm_verdict`): a diagnostic run holds
            // the build lease throughout and prewarm may time out waiting on it. That neither means
            // the model is broken nor should be cached as "unavailable" (the render chain would
            // skip everything until restart).
            match crate::vocoder_ort_session::prewarm_verdict(res) {
                Some(verdict) => {
                    *PREWARM.get_or_init(|| Mutex::new(None)).lock_or_recover() = Some(verdict);
                }
                None => PREWARM_STARTED.store(false, Ordering::Release),
            }
        });
}

/// Error message once definitively judged unavailable ("not attempted yet" is not unavailable).
fn confirmed_unavailable() -> Option<String> {
    let guard = PREWARM.get_or_init(|| Mutex::new(None)).lock_or_recover();
    match guard.as_ref() {
        Some(Err(e)) => Some(e.clone()),
        _ => None,
    }
}

/// Non-blocking availability query: never builds a session (building is left to background
/// prewarm / the explicit load path). Before prewarm completes it returns true (optimistic):
/// callers skip processor/separation/analysis paths on false, so optimism is the safe side, and
/// a real failure shows up on first real use or at prewarm completion and is cached.
pub fn is_available() -> bool {
    // Stay read-only: the host lifecycle starts prewarm explicitly and real analysis still loads
    // on demand, so a query must not create a background thread.
    match confirmed_unavailable() {
        Some(e) => {
            if debug_enabled() && !LOGGED_UNAVAILABLE.swap(true, Ordering::Relaxed) {
                log::warn!("fcpe_onnx: unavailable: {e}");
            }
            false
        }
        None => true,
    }
}

fn resample_f0_linear(values: &[f64], out_len: usize) -> Vec<f64> {
    if out_len == 0 {
        return Vec::new();
    }
    if values.is_empty() {
        return vec![0.0; out_len];
    }
    if values.len() == out_len {
        return values.to_vec();
    }
    if values.len() == 1 {
        return vec![values[0]; out_len];
    }
    if out_len == 1 {
        return vec![values[0]];
    }

    let in_len = values.len();
    let scale = (in_len - 1) as f64 / (out_len - 1) as f64;
    let mut out = vec![0.0f64; out_len];
    for (of, out_v) in out.iter_mut().enumerate() {
        let t_in = (of as f64) * scale;
        let i0 = t_in.floor() as usize;
        let i1 = (i0 + 1).min(in_len - 1);
        let frac = t_in - (i0 as f64);
        let a = values[i0];
        let b = values[i1];
        *out_v = a + (b - a) * frac;
    }
    out
}

fn sanitize_f0(mut f0: Vec<f64>, f0_floor: f64, f0_ceil: f64) -> Vec<f64> {
    let floor = f0_floor.max(1.0);
    let ceil = f0_ceil.max(floor);
    for v in &mut f0 {
        if !v.is_finite() || *v <= 0.0 {
            *v = 0.0;
            continue;
        }
        *v = v.clamp(floor, ceil);
    }
    f0
}

static CACHED_FCPE_SR: OnceLock<u32> = OnceLock::new();
static CACHED_FCPE_HOP: OnceLock<usize> = OnceLock::new();
static CACHED_FCPE_N_FFT: OnceLock<usize> = OnceLock::new();
static CACHED_FCPE_WIN: OnceLock<usize> = OnceLock::new();
static CACHED_FCPE_FMIN: OnceLock<f32> = OnceLock::new();
static CACHED_FCPE_FMAX: OnceLock<f32> = OnceLock::new();

fn env_fcpe_sr() -> u32 {
    *CACHED_FCPE_SR.get_or_init(|| {
        std::env::var("HIFISHIFTER_FCPE_SAMPLE_RATE")
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .filter(|&v| v > 0)
            .unwrap_or(16_000)
    })
}

fn env_fcpe_hop() -> usize {
    *CACHED_FCPE_HOP.get_or_init(|| {
        std::env::var("HIFISHIFTER_FCPE_HOP")
            .ok()
            .and_then(|s| s.trim().parse::<usize>().ok())
            .filter(|&v| v > 0)
            .unwrap_or(160)
    })
}

fn env_fcpe_n_fft() -> usize {
    *CACHED_FCPE_N_FFT.get_or_init(|| {
        std::env::var("HIFISHIFTER_FCPE_N_FFT")
            .ok()
            .and_then(|s| s.trim().parse::<usize>().ok())
            .filter(|&v| v > 0)
            .unwrap_or(1024)
    })
}

fn env_fcpe_win() -> usize {
    *CACHED_FCPE_WIN.get_or_init(|| {
        std::env::var("HIFISHIFTER_FCPE_WIN_SIZE")
            .ok()
            .and_then(|s| s.trim().parse::<usize>().ok())
            .filter(|&v| v > 0)
            .unwrap_or(1024)
    })
}

fn env_fcpe_fmin() -> f32 {
    *CACHED_FCPE_FMIN.get_or_init(|| {
        std::env::var("HIFISHIFTER_FCPE_FMIN")
            .ok()
            .and_then(|s| s.trim().parse::<f32>().ok())
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(0.0)
    })
}

fn env_fcpe_fmax(sr: u32) -> f32 {
    *CACHED_FCPE_FMAX.get_or_init(|| {
        std::env::var("HIFISHIFTER_FCPE_FMAX")
            .ok()
            .and_then(|s| s.trim().parse::<f32>().ok())
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or((sr as f32) * 0.5)
    })
}

/// STFT precomputation used by every analysis and determined only by process-level constants:
/// `n_fft` / `win_size` come from `CACHED_FCPE_*` (env read once, then fixed), so the window
/// coefficients and FFT plan are built once per process. The old code rebuilt `FftPlanner::new()`
/// + `hann_window()` on every inference, called every 30 s after chunking: pure waste.
struct MelStftPlan {
    n_fft: usize,
    win_size: usize,
    window: Arc<Vec<f32>>,
    fft: Arc<dyn rustfft::Fft<f32>>,
}

static MEL_STFT_PLAN: OnceLock<Mutex<Option<Arc<MelStftPlan>>>> = OnceLock::new();

fn mel_stft_plan_cached(n_fft: usize, win_size: usize) -> Arc<MelStftPlan> {
    let slot = MEL_STFT_PLAN.get_or_init(|| Mutex::new(None));
    let mut guard = slot.lock_or_recover();
    if let Some(plan) = guard.as_ref() {
        if plan.n_fft == n_fft && plan.win_size == win_size {
            // Release the lock right after taking the Arc: the whole mel computation must not be
            // serialized by it.
            return Arc::clone(plan);
        }
    }
    let mut planner = FftPlanner::<f32>::new();
    let plan = Arc::new(MelStftPlan {
        n_fft,
        win_size,
        window: Arc::new(crate::mel_utils::hann_window(win_size)),
        fft: planner.plan_fft_forward(n_fft),
    });
    *guard = Some(Arc::clone(&plan));
    plan
}

/// The mel filter bank flattened row-major `[n_mels x n_freqs]`, also fixed by process-level
/// constants and built once. Flattened (rather than keeping `Array2`) so "dot of one mel band
/// with the power spectrum" becomes a zip-sum over one contiguous slice; `Array2` `[[m, f]]`
/// element indexing cannot vectorize in a 128 x 513 double loop.
struct MelFilterbank {
    sr: u32,
    n_fft: usize,
    n_mels: usize,
    fmin: f32,
    fmax: f32,
    flat: Arc<Vec<f32>>,
}

static MEL_FILTERBANK: OnceLock<Mutex<Option<MelFilterbank>>> = OnceLock::new();

fn mel_filterbank_cached(
    sr: u32,
    n_fft: usize,
    n_mels: usize,
    fmin: f32,
    fmax: f32,
) -> Arc<Vec<f32>> {
    let slot = MEL_FILTERBANK.get_or_init(|| Mutex::new(None));
    let mut guard = slot.lock_or_recover();
    if let Some(cached) = guard.as_ref() {
        if cached.sr == sr
            && cached.n_fft == n_fft
            && cached.n_mels == n_mels
            && cached.fmin == fmin
            && cached.fmax == fmax
        {
            return Arc::clone(&cached.flat);
        }
    }
    let n_freqs = n_fft / 2 + 1;
    let bank = crate::mel_utils::mel_filterbank_slaney(sr, n_fft, n_mels, fmin, fmax);
    let mut flat = Vec::with_capacity(n_mels * n_freqs);
    for m in 0..n_mels {
        for f in 0..n_freqs {
            flat.push(bank[[m, f]]);
        }
    }
    let flat = Arc::new(flat);
    *guard = Some(MelFilterbank {
        sr,
        n_fft,
        n_mels,
        fmin,
        fmax,
        flat: Arc::clone(&flat),
    });
    flat
}

/// Computes the log-mel spectrum, returning `(mel, n_frames)`. `time_major` picks the output
/// layout: `true` is `[n_frames x n_mels]` (one frame's mel contiguous), `false` is
/// `[n_mels x n_frames]`; the caller asks for the axis the model expects, so a `[B,T,M]` model no
/// longer needs a whole-block transpose copy.
///
/// Why per-frame fusion instead of computing the whole spectrum first and multiplying the bank:
/// the old implementation wrote the power spectrum into an `n_freqs x n_frames` (513 x T) matrix
/// and multiplied the filter bank in a second pass. That matrix was the largest single allocation
/// of analysis: at 16 kHz / hop 160, one hour of material is 360k frames, so
/// 513 x 360k x 4 B ~ 739 MB, while every column (one frame) is consumed as soon as it is
/// computed and never revisited. Fused, only an `n_freqs`-long power scratch is needed, memory is
/// decoupled from material length, and the poor cache locality of strided writes across 513 rows
/// disappears.
fn build_mel_from_waveform(
    waveform: &[f32],
    in_sr: u32,
    n_mels: usize,
    time_major: bool,
) -> Result<(Vec<f32>, usize), String> {
    let target_sr = env_fcpe_sr();
    let hop = env_fcpe_hop();
    let n_fft = env_fcpe_n_fft();
    let win_size = env_fcpe_win();
    let fmin = env_fcpe_fmin();
    let fmax = env_fcpe_fmax(target_sr);

    if hop == 0 || n_fft == 0 || win_size == 0 || n_mels == 0 {
        return Err("fcpe mel config invalid".to_string());
    }
    // win_size and n_fft come from two independent env vars and must be cross-checked: with
    // win_size > n_fft, `fft_buf[i]` (0..win_size reaches past n_fft) and `fft_buf[win_size..]`
    // both index out of bounds and panic. The env vars are user-configurable input, so this must
    // become a recoverable Err.
    if win_size > n_fft {
        return Err(format!(
            "fcpe mel config invalid: HIFISHIFTER_FCPE_WIN_SIZE ({win_size}) must not exceed HIFISHIFTER_FCPE_N_FFT ({n_fft})"
        ));
    }

    let y = crate::mel_utils::linear_resample_mono(waveform, in_sr, target_sr);
    let pad_left = ((win_size as isize - hop as isize) / 2).max(0) as usize;
    let pad_right = ((win_size as isize - hop as isize + 1) / 2).max(0) as usize;
    let y = crate::mel_utils::reflect_pad(&y, pad_left, pad_right);
    if y.len() < win_size {
        return Ok((vec![(1e-9f32).ln(); n_mels], 1));
    }

    let n_frames = 1 + (y.len().saturating_sub(win_size)) / hop;
    let n_freqs = n_fft / 2 + 1;

    let plan = mel_stft_plan_cached(n_fft, win_size);
    let fb = mel_filterbank_cached(target_sr, n_fft, n_mels, fmin, fmax);

    let mut fft_buf = vec![Complex32::new(0.0, 0.0); n_fft];
    // Single-frame power spectrum scratch: the only working buffer independent of frame count.
    let mut power = vec![0.0f32; n_freqs];
    let mut frame_mel = vec![0.0f32; n_mels];
    let mut mel = vec![0.0f32; n_mels * n_frames];

    for frame in 0..n_frames {
        let start = frame * hop;
        for i in 0..win_size {
            fft_buf[i] = Complex32::new(y[start + i] * plan.window[i], 0.0);
        }
        for c in &mut fft_buf[win_size..] {
            *c = Complex32::new(0.0, 0.0);
        }
        plan.fft.process(&mut fft_buf);

        for (f, p) in power.iter_mut().enumerate() {
            let c = fft_buf[f];
            *p = (c.re * c.re + c.im * c.im).sqrt();
        }

        for (m, out) in frame_mel.iter_mut().enumerate() {
            let band = &fb[m * n_freqs..(m + 1) * n_freqs];
            let mut acc = 0.0f32;
            for (b, p) in band.iter().zip(power.iter()) {
                acc += b * p;
            }
            *out = (acc.max(1e-9)).ln();
        }

        if time_major {
            mel[frame * n_mels..(frame + 1) * n_mels].copy_from_slice(&frame_mel);
        } else {
            for (m, v) in frame_mel.iter().enumerate() {
                mel[m * n_frames + frame] = *v;
            }
        }
    }

    Ok((mel, n_frames))
}

fn decode_model_output_to_f0_hz(
    shape: &ort::value::Shape,
    data: &[f32],
    _f0_floor: f64,
    _f0_ceil: f64,
) -> Vec<f64> {
    if data.is_empty() {
        return Vec::new();
    }

    // Direct F0 output: [T], [1,T] or [B,T].
    let dims: &[i64] = shape;

    if dims.len() <= 2 {
        return data
            .iter()
            .map(|&v| {
                if v.is_finite() && v > 0.0 {
                    v as f64
                } else {
                    0.0
                }
            })
            .collect();
    }

    // Class/logit output (commonly 360 bins): [B,T,C] or [B,C,T].
    if dims.len() == 3 {
        let b = (dims[0].max(1)) as usize;
        let d1 = (dims[1].max(1)) as usize;
        let d2 = (dims[2].max(1)) as usize;

        let (t, c, btc_layout) = if d2 >= 64 {
            (d1, d2, true) // [B,T,C]
        } else if d1 >= 64 {
            (d2, d1, false) // [B,C,T]
        } else {
            (d1.max(d2), d1.min(d2).max(1), true)
        };

        if t == 0 || c == 0 {
            return Vec::new();
        }

        let total = b.saturating_mul(t).saturating_mul(c);
        if total == 0 || data.len() < total {
            return Vec::new();
        }

        // Precompute cent table matching HachiTune's initCentTable()
        let cent_table = get_cent_table(c);
        // HachiTune uses confidence threshold 0.05
        let threshold: f32 = 0.05;

        let mut out = Vec::with_capacity(t);
        for ti in 0..t {
            // Step 1: find global argmax (confidence check)
            let mut best_k = 0usize;
            let mut best_v = f32::NEG_INFINITY;

            for k in 0..c {
                let idx = if btc_layout { ti * c + k } else { k * t + ti };
                let v = data[idx];
                if v > best_v {
                    best_v = v;
                    best_k = k;
                }
            }

            // Confidence threshold (matching HachiTune)
            if best_v <= threshold {
                out.push(0.0);
                continue;
            }

            // Step 2: local weighted average in cent space (±4 bins)
            let local_start = best_k.saturating_sub(4);
            let local_end = (best_k + 4).min(c.saturating_sub(1));

            let mut weighted_sum = 0.0f64;
            let mut weight_sum = 0.0f64;

            for k in local_start..=local_end {
                let idx = if btc_layout { ti * c + k } else { k * t + ti };
                let v = data[idx] as f64;
                weighted_sum += cent_table[k] * v;
                weight_sum += v;
            }

            let hz = if weight_sum > 1e-9 {
                let cent = weighted_sum / weight_sum;
                cent_to_hz(cent)
            } else {
                0.0
            };
            out.push(hz);
        }
        return out;
    }

    data.iter()
        .map(|&v| {
            if v.is_finite() && v > 0.0 {
                v as f64
            } else {
                0.0
            }
        })
        .collect()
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
        log::warn!("fcpe_onnx: model io = {io_summary}");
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
        let n_mels = 128usize;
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
    f0_floor: f64,
    f0_ceil: f64,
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
    let (_shape, data) = first_out
        .1
        .try_extract_tensor::<f32>()
        .map_err(|e| format!("extract FCPE output failed: {e}"))?;
    Ok(decode_model_output_to_f0_hz(
        _shape, data, f0_floor, f0_ceil,
    ))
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

    let fp = if frame_period_ms.is_finite() && frame_period_ms > 0.1 {
        frame_period_ms
    } else {
        5.0
    };

    let target_frames = ((mono.len() as f64) / (sample_rate.max(1) as f64) * 1000.0 / fp)
        .round()
        .max(1.0) as usize;

    let shared = get_or_init_shared_session()?;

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

    let output_values =
        run_prepared_fcpe_input(&mut session, prepared, f0_floor, f0_ceil, &io.io_summary)?;

    if output_values.is_empty() {
        return Ok(vec![0.0; target_frames]);
    }

    let resized = resample_f0_linear(&output_values, target_frames);
    Ok(sanitize_f0(resized, f0_floor, f0_ceil))
}

#[cfg(test)]
mod tests;
