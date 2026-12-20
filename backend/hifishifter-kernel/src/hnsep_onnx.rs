//! Session, cache and inference orchestration for harmonic/noise separation (HNSEP).
//!
//! Design notes: docs/backend/hifishifter-kernel/hnsep_onnx.md

use crate::hnsep_chunk::{plan_chunks, HNSEP_FULL_MAX_SAMPLES};
use crate::sync::MutexExt;
use lru::LruCache;
use ort::session::Session;
use ort::value::Tensor;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

static ORT_INIT: OnceLock<Result<(), String>> = OnceLock::new();
struct SeparatorSession {
    runtime: Mutex<Session>,
    identity: blake3::Hash,
}
static SHARED_SESSION: OnceLock<Mutex<Option<Arc<SeparatorSession>>>> = OnceLock::new();
/// Cached EP name selected at session build time (for diagnostic reporting).
static SELECTED_EP: OnceLock<String> = OnceLock::new();
static LOGGED_UNAVAILABLE: AtomicBool = AtomicBool::new(false);

const HNSEP_MODEL_SR: u32 = 44_100;
/// STFT length: matches `n_fft` in `hnsep.yaml` (the model has a fixed 1025 bins).
const HNSEP_N_FFT: usize = 2048;
/// STFT hop: matches `hop_length` in `hnsep.yaml`.
const HNSEP_HOP: usize = 512;
/// Default HNSEP separation cache capacity (override with HIFISHIFTER_HNSEP_CACHE_CAPACITY).
const HNSEP_CACHE_CAPACITY_DEFAULT: usize = 128;
/// The cache charges the two stems by actual bytes; this is the kernel model-cache limit, and
/// extra use must be reported separately from the plugin budget.
const HNSEP_CACHE_BYTES_DEFAULT: usize = 128 * 1024 * 1024;
static SEPARATION_FLIGHT: Mutex<()> = Mutex::new(());
static CACHE_HITS: AtomicU64 = AtomicU64::new(0);
static INFERENCE_RUNS: AtomicU64 = AtomicU64::new(0);

/// Initial HNSEP cache capacity from the environment variable or the default.
fn hnsep_cache_initial_capacity() -> usize {
    std::env::var("HIFISHIFTER_HNSEP_CACHE_CAPACITY")
        .ok()
        .and_then(|raw| raw.trim().parse::<usize>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(HNSEP_CACHE_CAPACITY_DEFAULT)
}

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

fn default_model_dir_guess() -> Option<PathBuf> {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let p = manifest.join("resources").join("models").join("hnsep");
    if p.join("hnsep.onnx").is_file() {
        return Some(p);
    }

    // Dev-tree fallback: the model still lives under the app crate's `resources/` (what packaging
    // ships); see the same note in `nsf_hifigan_onnx.rs`.
    if let Some(app_p) = manifest.parent().map(|p| {
        p.join("src-tauri")
            .join("resources")
            .join("models")
            .join("hnsep")
    }) {
        if app_p.join("hnsep.onnx").is_file() {
            return Some(app_p);
        }
    }

    // Release / portable setup: the model sits in a models/ directory next to the executable
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            let p = exe_dir.join("models").join("hnsep");
            if p.join("hnsep.onnx").is_file() {
                return Some(p);
            }
        }
    }

    None
}

fn resolve_model_path() -> Result<PathBuf, String> {
    if let Some(onnx) = env_path("HIFISHIFTER_HNSEP_ONNX") {
        return Ok(onnx);
    }

    if let Some(dir) = crate::hnsep_model_dir()
        .map(|p| p.to_path_buf())
        .or_else(|| env_path("HIFISHIFTER_HNSEP_MODEL_DIR"))
        .or_else(default_model_dir_guess)
    {
        let onnx = dir.join("hnsep.onnx");
        if onnx.is_file() {
            return Ok(onnx);
        }
    }

    Err(
        "HNSEP ONNX model not found. Set HIFISHIFTER_HNSEP_ONNX or HIFISHIFTER_HNSEP_MODEL_DIR."
            .to_string(),
    )
}

/// The session is bound to the full digest of the actual model; a change during loading is
/// rejected so stems of an unknown version are never cached.
fn model_digest(path: &Path) -> Result<blake3::Hash, String> {
    use std::io::Read;
    let mut file =
        std::fs::File::open(path).map_err(|e| format!("hnsep model open failed: {e}"))?;
    let mut digest = blake3::Hasher::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let count = file
            .read(&mut buffer)
            .map_err(|e| format!("hnsep model read failed: {e}"))?;
        if count == 0 {
            break;
        }
        digest.update(&buffer[..count]);
    }
    Ok(digest.finalize())
}

fn build_session_with_ep(onnx_path: &Path) -> Result<SeparatorSession, String> {
    let digest = model_digest(onnx_path)?;
    let (session, ep) = crate::vocoder_ort_session::build_ort_session(
        onnx_path,
        crate::vocoder_ort_session::OrtSessionRole::Separator,
    )?;
    // Cache the EP name so diagnostics can report whether HNSEP is on GPU.
    if model_digest(onnx_path)? != digest {
        return Err("hnsep model changed during session build".into());
    }
    let _ = SELECTED_EP.set(ep.clone());
    let mut identity = blake3::Hasher::new();
    // The resource policy is part of the version too, so products of sessions with the old
    // retained arena do not borrow the cold-cache identity of the new policy.
    identity.update(b"hnsep-mask-stft-v3-cpu-transient-workspace");
    identity.update(digest.as_bytes());
    identity.update(ep.as_bytes());
    Ok(SeparatorSession {
        runtime: Mutex::new(session),
        identity: identity.finalize(),
    })
}

/// Returns the EP that was actually selected for the HNSEP session (for diagnostics).
pub fn selected_ep_name() -> Option<&'static str> {
    SELECTED_EP.get().map(|s| s.as_str())
}

/// The persistent content cache binds to the actually loaded model/EP, not to how often the user
/// switched devices.
pub fn cache_identity() -> Result<String, String> {
    Ok(get_or_init_shared_session()?.identity.to_hex().to_string())
}

fn get_or_init_shared_session(
) -> Result<Arc<SeparatorSession>, crate::vocoder_ort_session::SessionBuildError> {
    let mutex = SHARED_SESSION.get_or_init(|| Mutex::new(None));
    // Fast path: clone and return the existing session.
    if let Some(session) = mutex.lock_or_recover().clone() {
        return Ok(session);
    }
    // Slow path: build under the global build lock (serialized with Vocoder / FCPE so concurrent
    // D3D12 initialization cannot deadlock in the driver) and without holding the container lock:
    // a build takes seconds, and holding the container lock would stall device switching and
    // shutdown cleanup. Only one session build (create + smoke test) is allowed globally at a
    // time; DirectML device creation and first inference must not run concurrently with other DML
    // work (see `ort_session::session_build_lock`). A second arrival for the same module waits
    // here and reuses the result via the double check below. A hang is bounded by the smoke-test
    // timeout (the holder holds the lock at most one SMOKE_TEST_TIMEOUT, DirectML 10 s, then
    // DirectML is disabled and waiters continue on CPU). The wait is bounded (20 s): on timeout
    // it returns Err, this session load fails, that clip fails but the pass keeps going.
    let _build_flight =
        crate::vocoder_ort_session::acquire_session_build_lock(std::time::Duration::from_secs(20))?;
    // Double check: another thread (async prewarm after a device switch) may have built meanwhile.
    if let Some(session) = mutex.lock_or_recover().clone() {
        return Ok(session);
    }
    // The EP setting changed during the build (repeated device switching): drop the stale
    // result and rebuild.
    for _ in 0..3 {
        let generation_before = crate::vocoder_ort_session::ep_settings_generation();
        ensure_ort_init()?;
        let onnx_path = resolve_model_path()?;
        let session = build_session_with_ep(&onnx_path)?;
        if crate::vocoder_ort_session::ep_settings_generation() != generation_before {
            log::warn!("[hnsep] inference device changed during session build — rebuilding with the new EP");
            continue;
        }
        let mut guard = mutex.lock_or_recover();
        // Another thread (async prewarm / concurrent render thread) may have finished building:
        // reuse the existing session to avoid a needless replacement and repeated smoke test.
        if let Some(existing) = guard.as_ref() {
            return Ok(existing.clone());
        }
        let arc = Arc::new(session);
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
                log::error!("[hnsep] shared session dropped");
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        log::error!(
            "[hnsep] WARNING: could not acquire SHARED_SESSION lock at shutdown — giving up"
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
    // Async prewarm: rebuild the session in the background with the new EP at once, moving the
    // seconds-long build off the render hot path. Test processes must not leave stray build
    // threads; see `async_session_prewarm_enabled`.
    if !crate::vocoder_ort_session::async_session_prewarm_enabled() {
        return;
    }
    std::thread::Builder::new()
        .name("ort-session-prewarm-hnsep".into())
        .spawn(|| {
            if let Err(e) = get_or_init_shared_session() {
                log::warn!("[hnsep] session pre-warm failed: {e}");
            }
        })
        .ok();
}

/// Background prewarm result: None = not tried / in progress; Some(Ok) = ready; Some(Err) =
/// failed. The non-blocking basis of `is_available()`.
static PREWARM: OnceLock<Mutex<Option<Result<(), String>>>> = OnceLock::new();
static PREWARM_STARTED: AtomicBool = AtomicBool::new(false);

/// Starts a background session prewarm idempotently (never blocks the calling thread). Called
/// explicitly by app startup; `is_available()` only reads the result. A session build can take
/// seconds (the first GPU-EP inference especially) and must never happen on the UI thread /
/// frontend init commands / the engine worker / snapshot building, as that would block frontend
/// initialization and all IPC.
pub fn ensure_background_prewarm() {
    if PREWARM_STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("ort-prewarm-hnsep".to_string())
        .spawn(|| {
            // Prewarm must mute too: it builds a session and smoke-tests once, the same kind of
            // load as benchmarks, and it runs automatically at startup (the cause of reported
            // "noise at startup").
            let _busy = crate::diagnostics_busy::enter("prewarm-hnsep");
            let _budget = crate::vocoder_ort_session::DiagnosticBudget::enter(2);
            let res = get_or_init_shared_session().map(|_| ());
            // Not getting the lease is not a verdict (see `prewarm_verdict`): a diagnostics run
            // holds the build lease throughout and prewarm may time out waiting. That neither
            // means the model is broken nor should be cached as "unavailable" (the render chain
            // would skip entirely until restart).
            match crate::vocoder_ort_session::prewarm_verdict(res) {
                Some(verdict) => {
                    *PREWARM.get_or_init(|| Mutex::new(None)).lock_or_recover() = Some(verdict);
                }
                None => PREWARM_STARTED.store(false, Ordering::Release),
            }
        });
}

/// Error message once the model is definitely unavailable ("not tried yet" does not count).
fn confirmed_unavailable() -> Option<String> {
    let guard = PREWARM.get_or_init(|| Mutex::new(None)).lock_or_recover();
    match guard.as_ref() {
        Some(Err(e)) => Some(e.clone()),
        _ => None,
    }
}

/// Non-blocking availability query: never builds a session (building is left to background
/// prewarm / the explicit load path). Returns true (optimistic) before prewarm completes: on
/// false callers skip the processor / separation / analysis paths, so optimistic is the safe
/// side; real failures surface and are cached on first use or when prewarm completes.
pub fn is_available() -> bool {
    // An availability query does not change background task lifecycles; explicit app prewarm and
    // on-demand loading for real separation are both kept.
    match confirmed_unavailable() {
        Some(e) => {
            if debug_enabled() && !LOGGED_UNAVAILABLE.swap(true, Ordering::Relaxed) {
                log::warn!("hnsep_onnx: unavailable: {e}");
            }
            false
        }
        None => true,
    }
}

/// Load self-check: builds a session and runs one inference of the real shape, for the
/// diagnostics panel / manual troubleshooting. It must go through the production path (the
/// `hnsep_dsp` STFT + mask network) and deliberately runs only a minimal segment (32 frames) to
/// stay light (rationale: see the docs page).
pub fn probe_load() -> Result<String, String> {
    ensure_ort_init()?;
    let onnx_path = resolve_model_path()?;
    let session = Arc::new(build_session_with_ep(&onnx_path)?);

    // One segment of silence: length = SEGMENT_FRAMES * hop, enough to run the full pipeline.
    let samples = crate::hnsep_dsp::SEGMENT_FRAMES * HNSEP_HOP;
    let audio = vec![0.0f32; samples];
    let window = crate::hnsep_dsp::periodic_hann(HNSEP_N_FFT);
    let bins = HNSEP_N_FFT / 2 + 1;

    let harmonic =
        crate::hnsep_dsp::separate(&audio, HNSEP_N_FFT, HNSEP_HOP, &window, |mask_input| {
            let frames = mask_input.len() / 2 / bins;
            let tensor = Tensor::from_array((
                [1usize, 2, bins, frames],
                mask_input.to_vec().into_boxed_slice(),
            ))
            .map_err(|e| format!("build spec tensor failed: {e}"))?;
            let mut guard = session.runtime.lock_or_recover();
            let outputs = guard
                .run(ort::inputs![tensor])
                .map_err(|e| format!("hnsep ort session run failed: {e}"))?;
            let output = outputs
                .into_iter()
                .next()
                .ok_or_else(|| "hnsep ort returned no output".to_string())?;
            let (_, mask) = output
                .1
                .try_extract_tensor::<f32>()
                .map_err(|e| format!("hnsep mask extract failed: {e}"))?;
            Ok(mask.to_vec())
        })?;

    if harmonic.len() != samples {
        return Err(format!(
            "hnsep probe: expected {samples} samples, got {}",
            harmonic.len()
        ));
    }
    if !harmonic.iter().all(|v| v.is_finite()) {
        return Err("hnsep probe: non-finite output".to_string());
    }
    Ok(format!(
        "hnsep_onnx: OK (mask-only)\n  onnx: {}\n  sr={} n_fft={} hop={}",
        onnx_path.display(),
        HNSEP_MODEL_SR,
        HNSEP_N_FFT,
        HNSEP_HOP
    ))
}

#[derive(Clone)]
struct HnsepCacheEntry {
    harmonic: Arc<Vec<f32>>,
    noise: Arc<Vec<f32>>,
}

type SeparationKey = [u8; 32];
struct SeparationCache {
    entries: LruCache<SeparationKey, HnsepCacheEntry>,
    bytes: usize,
    max_bytes: usize,
}
impl SeparationCache {
    fn new(capacity: usize, max_bytes: usize) -> Self {
        Self {
            entries: LruCache::new(NonZeroUsize::new(capacity.max(1)).unwrap()),
            bytes: 0,
            max_bytes,
        }
    }
    fn entry_bytes(entry: &HnsepCacheEntry) -> usize {
        (entry.harmonic.len() + entry.noise.len()).saturating_mul(std::mem::size_of::<f32>())
    }
    /// Successful stems are cached only by bounded strong references; an over-budget entry may be
    /// returned to the caller but does not evict other useful cache entries.
    fn put(&mut self, key: SeparationKey, entry: HnsepCacheEntry) {
        let bytes = Self::entry_bytes(&entry);
        if bytes > self.max_bytes {
            return;
        }
        if let Some(old) = self.entries.pop(&key) {
            self.bytes -= Self::entry_bytes(&old);
        }
        while self.bytes.saturating_add(bytes) > self.max_bytes
            || self.entries.len() == self.entries.cap().get()
        {
            let Some((_, old)) = self.entries.pop_lru() else {
                break;
            };
            self.bytes -= Self::entry_bytes(&old);
        }
        self.entries.put(key, entry);
        self.bytes += bytes;
    }
}
static HNSEP_CACHE: OnceLock<Mutex<SeparationCache>> = OnceLock::new();

fn global_cache() -> &'static Mutex<SeparationCache> {
    HNSEP_CACHE.get_or_init(|| {
        let cap = hnsep_cache_initial_capacity();
        log::warn!(
            "[hnsep] LRU cache initialized with capacity={cap}, bytes={HNSEP_CACHE_BYTES_DEFAULT}"
        );
        Mutex::new(SeparationCache::new(cap, HNSEP_CACHE_BYTES_DEFAULT))
    })
}

/// Ensures the HNSEP separation cache capacity is at least the given value (grow only). The
/// render thread may call it before a batch render to scale with the clip count on the track,
/// avoiding LRU eviction and repeated inference when there are many slices.
pub fn ensure_cache_capacity(min_capacity: usize) {
    let next = min_capacity.max(1);
    let mut cache = global_cache().lock_or_recover();
    let current_cap = cache.entries.cap().get();
    if next > current_cap {
        cache.entries.resize(NonZeroUsize::new(next).unwrap());
        log::warn!("[hnsep] LRU cache resized: {current_cap} -> {next}");
    }
}

/// Clears all harmonic/noise separation caches. A low-frequency whole-cache entry kept for
/// compatibility with the original app; normal lookups already avoid a same-length source-swap
/// false hit through the full content digest.
pub fn clear_separation_cache() {
    let mut cache = global_cache().lock_or_recover();
    let cleared = cache.entries.len();
    cache.entries.clear();
    cache.bytes = 0;
    if cleared > 0 {
        log::warn!("[hnsep] separation cache cleared ({cleared} entries)");
    }
}

/// Separation depends only on the actual full mono PCM, sample rate and the loaded model/EP, not
/// on clip / view / track names. Identical content is shared across components; a same-path,
/// same-length source swap (including changes in the middle samples) must invalidate.
fn separation_cache_key(audio: &[f32], sample_rate: u32, model: blake3::Hash) -> SeparationKey {
    let mut hash = blake3::Hasher::new();
    hash.update(b"hnsep-complete-mono-pcm-v2");
    hash.update(model.as_bytes());
    hash.update(&sample_rate.to_le_bytes());
    hash.update(&(audio.len() as u64).to_le_bytes());
    hash_f32_slice(&mut hash, audio);
    *hash.finalize().as_bytes()
}

/// Feeds an f32 slice into the hash as a whole bit pattern (one `update`, not per sample: 3×10⁷
/// calls for ten minutes of 48k mono). SAFETY: `[f32]` has no padding and alignment 4, so
/// reinterpreting as `[u8]` is always valid (equivalent to `bytemuck::cast_slice`).
fn hash_f32_slice(hash: &mut blake3::Hasher, samples: &[f32]) {
    if samples.is_empty() {
        return;
    }
    let bytes = unsafe {
        std::slice::from_raw_parts(
            samples.as_ptr().cast::<u8>(),
            std::mem::size_of_val(samples),
        )
    };
    hash.update(bytes);
}

/// Read only by non-realtime diagnostics / the worker; excludes session-build smoke tests.
pub fn separation_cache_stats() -> (u64, u64, usize) {
    let bytes = global_cache().lock_or_recover().bytes;
    (
        CACHE_HITS.load(Ordering::Relaxed),
        INFERENCE_RUNS.load(Ordering::Relaxed),
        bytes,
    )
}

/// Get the noise stem for a clip, for use in computing breath_noise_stereo
/// without a second full ProcessorChain pass.
///
/// This is a convenience wrapper around [`infer_harmonic_noise_mono`] that
/// only returns the noise component. Used by `render_single_clip` to avoid
/// double HiFiGAN rendering in the breath path.
pub fn infer_noise_mono(
    clip_id: &str,
    audio_mono: &[f32],
    sample_rate: u32,
    channel_index: u16,
    source_fingerprint: Option<u64>,
) -> Result<Arc<Vec<f32>>, String> {
    infer_harmonic_noise_mono(
        clip_id,
        audio_mono,
        sample_rate,
        channel_index,
        source_fingerprint,
    )
    .map(|(_, noise)| noise)
}

fn run_mask(session: &SeparatorSession, mask_input: &[f32]) -> Result<Vec<f32>, String> {
    let sep_frames = mask_input.len() / 2 / (HNSEP_N_FFT / 2 + 1);
    let spec_tensor = Tensor::from_array((
        [1usize, 2, HNSEP_N_FFT / 2 + 1, sep_frames],
        mask_input.to_vec().into_boxed_slice(),
    ))
    .map_err(|e| format!("build hnsep spec tensor failed: {e}"))?;
    let mut session_guard = session.runtime.lock_or_recover();
    INFERENCE_RUNS.fetch_add(1, Ordering::Relaxed);
    let outputs = session_guard
        .run(ort::inputs![spec_tensor])
        .map_err(|e| format!("hnsep ort run failed: {e}"))?;
    let output = outputs
        .into_iter()
        .next()
        .ok_or_else(|| "hnsep ort returned no output".to_string())?;
    let (_, mask_tensor) = output
        .1
        .try_extract_tensor::<f32>()
        .map_err(|e| format!("hnsep mask output extract failed: {e}"))?;
    Ok(mask_tensor.to_vec())
}

fn separate_chunked(
    model_audio: &[f32],
    window: &[f64],
    session: &SeparatorSession,
) -> Result<Vec<f32>, String> {
    let chunks = plan_chunks(model_audio.len());
    if chunks.is_empty() {
        return Err("hnsep: chunk plan rejected input length".to_string());
    }
    let mut out = vec![0.0f32; model_audio.len()];
    let mut previous_core_end = 0usize;
    for (index, chunk) in chunks.iter().enumerate() {
        crate::hnsep_resources::preflight(chunk.input_end - chunk.input_start, HNSEP_MODEL_SR)?;
        let input = &model_audio[chunk.input_start..chunk.input_end];
        let harmonic =
            crate::hnsep_dsp::separate(input, HNSEP_N_FFT, HNSEP_HOP, window, |mask_input| {
                run_mask(session, mask_input)
            })?;
        let core_start = chunk.core_start - chunk.input_start;
        let core_end = chunk.core_end - chunk.input_start;
        if core_end > harmonic.len() {
            return Err(format!("hnsep chunk {index} returned short output"));
        }
        let core = &harmonic[core_start..core_end];
        if index == 0 {
            out[..chunk.core_end].copy_from_slice(core);
        } else {
            let overlap_start = chunk.core_start;
            let overlap_end = previous_core_end.min(chunk.core_end);
            let overlap_len = overlap_end.saturating_sub(overlap_start);
            for offset in 0..overlap_len {
                let alpha = (offset as f32 + 1.0) / (overlap_len as f32 + 1.0);
                let index = overlap_start + offset;
                out[index] = out[index] * (1.0 - alpha) + core[offset] * alpha;
            }
            let copy_start = overlap_end.saturating_sub(chunk.core_start);
            out[overlap_end..chunk.core_end].copy_from_slice(&core[copy_start..]);
        }
        previous_core_end = chunk.core_end;
    }
    // The plan guarantees full coverage; samples past the last segment stay 0 only on a bad plan.
    if previous_core_end != model_audio.len() {
        return Err("hnsep: chunk plan did not cover the whole input".to_string());
    }
    Ok(out)
}

/// Whole-clip separation keeps the original DSP semantics; the full-content cache and
/// single-flight live on the worker, and HNSEP is never chunked.
pub fn infer_harmonic_noise_mono(
    _clip_id: &str,
    audio_mono: &[f32],
    sample_rate: u32,
    _channel_index: u16,
    _source_fingerprint: Option<u64>,
) -> Result<(Arc<Vec<f32>>, Arc<Vec<f32>>), String> {
    // Non-blocking availability check: the real session build is done by the load path below (on
    // demand on this calling thread, never synchronously on UI / command / snapshot-build paths).
    if !is_available() {
        return Err("hnsep: model unavailable".to_string());
    }

    if sample_rate == 0 || audio_mono.iter().any(|v| !v.is_finite()) {
        return Err("hnsep: invalid PCM".into());
    }
    let audio_len = audio_mono.len();
    let session = get_or_init_shared_session()?;
    let cache_key = separation_cache_key(audio_mono, sample_rate, session.identity);
    // ORT already uses the single separator serially; the single-flight boundary moves up to the
    // cache re-check to avoid concurrent duplicate STFT/inference. Recover from poisoning instead
    // of erroring: this lock is held across STFT → inference → resampling, and the render loop's
    // catch_unwind may fire while it is held; "poisoned means permanent failure" would fail all
    // HNSEP separation until restart. Mutex semantics still hold after poisoning, as in the
    // repo-wide into_inner recovery policy.
    let _flight = SEPARATION_FLIGHT.lock_or_recover();
    {
        let mut cache = global_cache().lock_or_recover();
        if let Some(entry) = cache.entries.get(&cache_key) {
            // Verify length consistency before returning cached result.
            // If the cached audio differs in length from the request, treat as miss
            // (can happen when clip is trimmed/stretched after caching).
            if entry.harmonic.len() == audio_len && entry.noise.len() == audio_len {
                CACHE_HITS.fetch_add(1, Ordering::Relaxed);
                return Ok((entry.harmonic.clone(), entry.noise.clone()));
            }
            // Cached result length mismatch → remove and re-infer below.
            if let Some(old) = cache.entries.pop(&cache_key) {
                cache.bytes -= SeparationCache::entry_bytes(&old);
            }
        }
    }

    // A successful cache hit needs no whole-span workspace allocation; short clips take the
    // whole-span path, long clips get a per-chunk resource pre-check inside separate_chunked.
    let model_audio = if sample_rate == HNSEP_MODEL_SR {
        audio_mono.to_vec()
    } else {
        crate::mel_utils::linear_resample_mono(audio_mono, sample_rate, HNSEP_MODEL_SR)
    };

    // ── Spectral-domain separation: STFT → mask network → ISTFT ─────────
    //
    // The model only computes the mask; STFT/ISTFT are on the Rust side (`hnsep_dsp`), as in
    // OpenUtau's `Hnsep.cs`, and that is what gives the GPU operators to accelerate.
    let window = crate::hnsep_dsp::periodic_hann(HNSEP_N_FFT);
    let harmonic = if model_audio.len() > HNSEP_FULL_MAX_SAMPLES {
        log::warn!(
            "[hnsep] long clip: {} samples -> bounded chunks (core={}s context={}s)",
            model_audio.len(),
            crate::hnsep_chunk::HNSEP_CHUNK_CORE_SAMPLES as f64 / HNSEP_MODEL_SR as f64,
            crate::hnsep_chunk::HNSEP_CHUNK_CONTEXT_SAMPLES as f64 / HNSEP_MODEL_SR as f64,
        );
        separate_chunked(&model_audio, &window, session.as_ref())?
    } else {
        crate::hnsep_resources::preflight(audio_len, sample_rate)?;
        crate::hnsep_dsp::separate(
            &model_audio,
            HNSEP_N_FFT,
            HNSEP_HOP,
            &window,
            |mask_input| run_mask(session.as_ref(), mask_input),
        )?
    };

    // Noise = original − harmonic, subtracted at the model sample rate (as the waveform-domain
    // model defines it). Do it before resampling back to the output rate: model_audio and
    // harmonic share domain and length here, so `h + n == model_audio` holds exactly.
    let noise: Vec<f32> = model_audio
        .iter()
        .zip(harmonic.iter())
        .map(|(a, h)| a - h)
        .collect();

    // ── Resample back to the output rate ──────────────────────────────────
    //
    // The stems must be resampled back, not truncated / zero-padded: they are at 44100 after the
    // input was resampled to the model's native rate (see the docs page). Linear resampling is
    // linear, so `h + n == x` also holds at non-native rates (up to float error).
    let (harmonic, noise) = if sample_rate == HNSEP_MODEL_SR {
        (harmonic, noise)
    } else {
        (
            crate::mel_utils::linear_resample_mono(&harmonic, HNSEP_MODEL_SR, sample_rate),
            crate::mel_utils::linear_resample_mono(&noise, HNSEP_MODEL_SR, sample_rate),
        )
    };
    let (mut harmonic, mut noise) = (harmonic, noise);

    // Length normalization: ensure output matches input length exactly.
    // Resampling can produce ±1 sample drift; truncate or zero-pad as needed.
    let target_len = audio_mono.len();
    if harmonic.len() < target_len {
        harmonic.resize(target_len, 0.0);
    } else if harmonic.len() > target_len {
        harmonic.truncate(target_len);
    }
    if noise.len() < target_len {
        noise.resize(target_len, 0.0);
    } else if noise.len() > target_len {
        noise.truncate(target_len);
    }

    let harmonic_arc = Arc::new(harmonic);
    let noise_arc = Arc::new(noise);
    if harmonic_arc
        .iter()
        .chain(noise_arc.iter())
        .any(|v| !v.is_finite())
    {
        return Err("hnsep: non-finite separation output".into());
    }
    let entry = HnsepCacheEntry {
        harmonic: harmonic_arc.clone(),
        noise: noise_arc.clone(),
    };
    let mut cache = global_cache().lock_or_recover();
    cache.put(cache_key, entry);

    Ok((harmonic_arc, noise_arc))
}

#[cfg(test)]
mod content_cache_tests;
