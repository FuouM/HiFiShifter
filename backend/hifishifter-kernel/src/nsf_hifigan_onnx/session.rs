//! Shared vocoder ORT session, active EP tracking, model identity and EP switching.
//!
//! Design notes: docs/backend/hifishifter-kernel/nsf_hifigan_onnx/session.md

use super::chunking::{chunk_max_frames, chunk_overlap_frames};
use super::config::NsfHifiganConfig;
use super::model_paths::{read_config, resolve_model_paths};
use super::run::NEURAL_RUNS;
use crate::ort::init::ensure_ort_init_logged;
use crate::ort::shared_session::{PoisonPolicy, SharedSession};
use ort::session::Session;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, OnceLock, RwLock};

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

fn build_session_with_ep(onnx_path: &Path) -> Result<Session, String> {
    let (session, ep) = crate::vocoder_ort_session::build_ort_session(
        onnx_path,
        crate::vocoder_ort_session::OrtSessionRole::Vocoder,
    )?;
    set_active_ep(&ep);
    Ok(session)
}

pub fn probe_load() -> Result<String, String> {
    ensure_ort_init_logged()?;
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

/// Process-wide shared ORT Session container; the Mutex lets us swap the Session to switch EPs.
pub(super) struct SharedVocoder {
    pub(super) runtime: Arc<Mutex<Session>>,
    pub(super) cfg: NsfHifiganConfig,
    pub(super) identity: blake3::Hash,
}
pub(super) static SESSION: SharedSession<SharedVocoder> =
    SharedSession::new("nsf_hifigan", PoisonPolicy::Error);

/// Streams a hash of the full model/config content; runs only when the worker builds a session,
/// never guessing the version from path/size/head/tail.
pub(super) fn digest_model_files(onnx: &Path, config: &Path) -> Result<blake3::Hash, String> {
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
pub(super) static SESSION_EPOCH: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// Drop the shared ORT session to release GPU memory. Called on app exit.
pub fn drop_shared_session() {
    SESSION.drop_at_shutdown(log::Level::Warn);
}

/// Initializes (or fetches) the global Session. Key constraint: the container lock is never held
/// across a build (builds take seconds and can hang on driver problems). Flow: quick check under
/// the container lock, release, build under the global build lock, write back; if the EP
/// generation changed meanwhile, discard and rebuild (up to 3 times). D3D12/DML creation is
/// serialized inside the builder by `session_build_lock`; the smoke test runs outside it. The
/// loop itself lives in `SharedSession::get_or_build`.
pub(super) fn get_or_init_shared_session(
) -> Result<Arc<SharedVocoder>, crate::vocoder_ort_session::SessionBuildError> {
    SESSION.get_or_build(|| {
        ensure_ort_init_logged()?;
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
        Ok(SharedVocoder {
            runtime: Arc::new(Mutex::new(session)),
            cfg,
            identity: identity.finalize(),
        })
    })
}

pub fn update_ort_ep(choice: &str, device_id: Option<i32>) {
    let ep_str = choice.trim().to_lowercase();

    // Store the runtime EP override (kept in the ort_session module).
    crate::vocoder_ort_session::set_runtime_ep_override(Some(ep_str));
    // Store the DirectML device ID override.
    crate::vocoder_ort_session::set_runtime_dml_device_id(device_id);

    // Reset the global Session; the next render request recreates it with the new EP.
    SESSION.reset();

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
