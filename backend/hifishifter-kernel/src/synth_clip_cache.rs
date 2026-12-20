//! Render caches: chunk synthesis cache key (`compute_param_hash`), the whole-clip prerender
//! cache (`RenderedClipCache`) and render-state integration.
//!
//! Design notes: docs/backend/hifishifter-kernel/synth_clip_cache.md

use crate::sync::MutexExt;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::{Mutex, OnceLock};

use crate::pitch_editing::PitchCurvesSnapshot;

use crate::byte_budget_cache::ByteBudgetCache;
use crate::clip_rendering_state::{global_clip_rendering_state, ClipRenderingState};

pub fn get_clip_rendering_state(clip_id: &str) -> Option<ClipRenderingState> {
    let state_manager = global_clip_rendering_state()
        .lock()
        .unwrap_or_else(|e: std::sync::PoisonError<_>| e.into_inner());

    state_manager.get_state(clip_id).map(|info| info.state)
}

// --- param_hash computation ---

/// Whether a curve parameter holds its last value beyond the curve end
/// (`renderer::chain::sample_curve_at_abs_sec` family). Decided by name; unknown names
/// default to hold-last (safe direction: over-invalidating is harmless, a stale hit is not).
fn is_hold_last_curve(param_id: &str) -> bool {
    param_id != "formant_shift_cents"
}

/// Mixes the last value of a hold-last curve into the hash when the window passes the curve
/// end (the slice is empty there, so the tail value would otherwise never be hashed).
macro_rules! mix_hold_last_tail {
    ($h:expr, $key:expr, $curve:expr, $start_idx:expr, $end_idx:expr) => {
        if $end_idx > $curve.len() && !$curve.is_empty() && is_hold_last_curve($key) {
            let last = $curve[$curve.len() - 1];
            for &b in &last.to_bits().to_le_bytes() {
                $h ^= b as u64;
                $h = $h.wrapping_mul(1099511628211u64);
            }
        }
    };
}

/// Computes the parameter hash of a clip (FNV-1a 64-bit).
///
/// Inputs: `clip_id`, the `start_frame` / `end_frame` window (timeline frames), `sr`, the
/// parts of `pitch_edit` (timeline-absolute) and `pitch_orig` overlapping the window,
/// `extra_curves` (AutomationCurve) and `extra_params` (StaticEnum).
///
/// `pitch_orig_origin_sec` declares the timeline second at which `pitch_orig` index 0 sits
/// (0 for timeline-absolute curves, the clip start for clip-local ones); see the docs page.
///
/// Any parameter change changes the hash, invalidating the cache.
pub fn compute_param_hash<K, V, I>(
    clip_id: &str,
    start_frame: u64,
    end_frame: u64,
    sr: u32,
    channel_index: u16,
    renderer_id: &str,
    curves: &PitchCurvesSnapshot<'_>,
    pitch_orig_origin_sec: f64,
    extra_curves: I,
    extra_params: &std::collections::HashMap<String, f64>,
) -> u64
where
    K: AsRef<str>,
    V: AsRef<[f32]>,
    I: IntoIterator<Item = (K, V)>,
{
    let mut h: u64 = 14695981039346656037u64;

    macro_rules! mix_bytes {
        ($bytes:expr) => {
            for &b in $bytes {
                h ^= b as u64;
                h = h.wrapping_mul(1099511628211u64);
            }
        };
    }

    mix_bytes!(clip_id.as_bytes());
    mix_bytes!(renderer_id.as_bytes());
    mix_bytes!(&start_frame.to_le_bytes());
    mix_bytes!(&end_frame.to_le_bytes());
    mix_bytes!(&sr.to_le_bytes());
    // Mix in the channel bit: per-channel fan-out calls with the same clip/params, and without it
    // the second channel would hit the first channel's cache (stereo collapse).
    mix_bytes!(&channel_index.to_le_bytes());

    let fp = curves.frame_period_ms.max(0.1);
    let start_sec = start_frame as f64 / sr.max(1) as f64;
    let end_sec = end_frame as f64 / sr.max(1) as f64;
    let start_idx = ((start_sec * 1000.0) / fp).floor().max(0.0) as usize;
    let end_idx = ((end_sec * 1000.0) / fp).ceil().max(0.0) as usize;

    // `pitch_orig` (source F0 / clip_midi) is hashed as a time-range slice too: `midi_fn` falls
    // back to `clip_midi` where `pitch_edit` is unedited, and re-running pitch analysis changes
    // `pitch_orig` while keeping `pitch_edit`. `start_idx`/`end_idx` are timeline-absolute and
    // must be shifted by `pitch_orig_origin_sec` back to the curve's local index first.
    {
        let orig = &curves.pitch_orig;
        let origin = if pitch_orig_origin_sec.is_finite() {
            pitch_orig_origin_sec.max(0.0)
        } else {
            0.0
        };
        let local_lo_sec = (start_sec - origin).max(0.0);
        let local_hi_sec = (end_sec - origin).max(0.0);
        let orig_lo = (((local_lo_sec * 1000.0) / fp).floor().max(0.0) as usize).min(orig.len());
        let orig_hi = (((local_hi_sec * 1000.0) / fp).ceil().max(0.0) as usize).min(orig.len());
        let orig_lo = orig_lo.min(orig_hi);
        for &v in &orig[orig_lo..orig_hi] {
            mix_bytes!(&v.to_bits().to_le_bytes());
        }
    }

    let edit = &curves.pitch_edit;
    let lo = start_idx.min(edit.len());
    let hi = end_idx.min(edit.len());
    for &v in &edit[lo..hi] {
        mix_bytes!(&v.to_bits().to_le_bytes());
    }

    // Mix in extra_curves (AutomationCurve), sorted by key for determinism. Hashed as a time
    // slice, not the whole curve, so editing one part only invalidates intersecting chunks.
    // Index = abs_sec * 1000 / frame_period_ms, clamped with `.min(len)`; an empty curve
    // mixes only the key name (equivalent to "not edited").
    let mut sorted_curves: Vec<(K, V)> = extra_curves.into_iter().collect();
    sorted_curves.sort_by(|(k1, _), (k2, _)| k1.as_ref().cmp(k2.as_ref()));
    for (k, v) in sorted_curves {
        mix_bytes!(k.as_ref().as_bytes());
        let curve = v.as_ref();
        let lo = start_idx.min(curve.len());
        let hi = end_idx.min(curve.len());
        for &val in &curve[lo..hi] {
            mix_bytes!(&val.to_bits().to_le_bytes());
        }
        mix_hold_last_tail!(h, k.as_ref(), curve, start_idx, end_idx);
    }

    let mut sorted_params: Vec<(&String, &f64)> = extra_params.iter().collect();
    sorted_params.sort_by_key(|(k, _)| k.as_str());
    for (k, v) in sorted_params {
        mix_bytes!(k.as_bytes());
        mix_bytes!(&v.to_le_bytes());
    }

    h
}

// --- Whole-clip render cache (Phase 2: clip-level prerender + realtime mix) ---

const DEFAULT_RENDERED_CLIP_CAPACITY: usize = 1024;

static RENDERED_CLIP_CAPACITY: OnceLock<usize> = OnceLock::new();

fn rendered_clip_capacity() -> usize {
    *RENDERED_CLIP_CAPACITY.get_or_init(|| {
        std::env::var("HIFISHIFTER_RENDERED_CLIP_CACHE_CAPACITY")
            .ok()
            .and_then(|raw| raw.trim().parse::<usize>().ok())
            .filter(|v| *v > 0)
            .unwrap_or(DEFAULT_RENDERED_CLIP_CAPACITY)
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RenderedClipCacheKey {
    pub clip_id: String,
    /// Combined parameter hash (pitch_edit + source_path + trim + playback_rate).
    pub param_hash: u64,
}

/// Entry of the whole-clip render cache: the prerendered full-clip stereo PCM.
#[derive(Debug, Clone)]
pub struct RenderedClipCacheEntry {
    /// Stereo interleaved PCM (from clip-local frame 0), length = clip_frames * 2.
    pub pcm_stereo: Arc<Vec<f32>>,
    /// Optional separate breath stem, mixed in the playback callback by the current breath_gain.
    pub breath_noise_stereo: Option<Arc<Vec<f32>>>,
    pub frames: u64,
    pub sample_rate: u32,
    /// Active take id of the clip at render time. Lets the pad (fallback) lookup reject renders
    /// of another take (e.g. after undo); `None` = old/unknown entry, allowed.
    pub rendered_take_id: Option<String>,
}

/// Byte-budgeted LRU cache of whole-clip render results. The audio callback reads
/// `EngineClip.rendered_pcm` directly, not this cache; it is queried in `build_snapshot`.
pub struct RenderedClipCache {
    inner: ByteBudgetCache<RenderedClipCacheKey, RenderedClipCacheEntry>,
}

impl RenderedClipCache {
    pub fn new(capacity: usize, budget_bytes: u64) -> Self {
        Self {
            inner: ByteBudgetCache::new(capacity, budget_bytes),
        }
    }

    /// Looks up an entry; a hit moves the key to the front (most recent).
    pub fn get(&mut self, key: &RenderedClipCacheKey) -> Option<&RenderedClipCacheEntry> {
        self.inner.get(key)
    }

    /// Whether an entry exists (does not touch LRU order; see
    /// `commands::playback::retain_clips_needing_work`).
    pub fn contains_key(&self, key: &RenderedClipCacheKey) -> bool {
        self.inner.contains_key(key)
    }

    /// Inserts an entry; the byte budget drives eviction.
    pub fn insert(&mut self, key: RenderedClipCacheKey, entry: RenderedClipCacheEntry) {
        let pcm_bytes = entry.pcm_stereo.len() as u64 * 4;
        let noise_bytes = entry
            .breath_noise_stereo
            .as_ref()
            .map(|n| n.len() as u64 * 4)
            .unwrap_or(0);
        let weight = pcm_bytes + noise_bytes;
        self.inner.insert(key, entry, weight);
    }

    pub fn invalidate(&mut self, clip_id: &str) {
        self.inner.invalidate_where(|k| k.clip_id == clip_id);
    }

    pub fn clear(&mut self) {
        self.inner.clear();
    }

    pub fn len(&self) -> usize {
        self.inner.len()
    }

    pub fn total_bytes(&self) -> u64 {
        self.inner.total_bytes()
    }

    pub fn ensure_capacity(&mut self, min_capacity: usize) {
        self.inner.ensure_capacity(min_capacity);
    }
}

// --- Global whole-clip render cache instance ---

static GLOBAL_RENDERED_CLIP_CACHE: OnceLock<Mutex<RenderedClipCache>> = OnceLock::new();

/// Returns the process-wide whole-clip render cache, initialized on first use with capacity
/// `rendered_clip_capacity()`.
pub fn global_rendered_clip_cache() -> &'static Mutex<RenderedClipCache> {
    GLOBAL_RENDERED_CLIP_CACHE.get_or_init(|| {
        let budget = crate::byte_budget_cache::env_cache_budget_bytes() / 2; // 1/2 of total budget
        Mutex::new(RenderedClipCache::new(rendered_clip_capacity(), budget))
    })
}

// --- Pending rendered keys (render thread -> snapshot cache_key hand-off) ---

static PENDING_RENDERED_KEYS: OnceLock<Mutex<HashMap<String, RenderedClipCacheKey>>> =
    OnceLock::new();

/// Process-wide pending_rendered_keys: the render thread writes `(clip_id, cache_key)` after
/// rendering, and `build_snapshot` looks the key up here first (avoids double-hash drift).
pub fn global_pending_rendered_keys() -> &'static Mutex<HashMap<String, RenderedClipCacheKey>> {
    PENDING_RENDERED_KEYS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Render thread: registers a clip's cache_key after rendering or a cache hit; the caller
/// must then notify the engine (`crate::audio_engine::AudioEngine::refresh_rendered_snapshot`),
/// the only way to release "wait in place for render".
pub fn register_pending_rendered_key(clip_id: &str, key: RenderedClipCacheKey) {
    let mut map = global_pending_rendered_keys().lock_or_recover();
    map.insert(clip_id.to_string(), key);
}

/// `build_snapshot`: looks up a clip's render-thread cache_key (avoids recomputing the hash).
pub fn lookup_pending_rendered_key(clip_id: &str) -> Option<RenderedClipCacheKey> {
    let map = global_pending_rendered_keys().lock_or_recover();
    map.get(clip_id).cloned()
}

pub fn remove_pending_rendered_key(clip_id: &str) {
    let mut map = global_pending_rendered_keys().lock_or_recover();
    map.remove(clip_id);
}

pub fn clear_pending_rendered_keys() {
    let mut map = global_pending_rendered_keys().lock_or_recover();
    map.clear();
}

// --- Pad suppression while waiting at playback start ---
//
// A "pad" is the fallback to a clip's previous render when the current params are not yet
// rendered (see `build_snapshot`). At playback start the pad is wrong, so `play_original`
// registers the clips still needing render here and `build_snapshot` skips the pad for them.
// Lifecycle: registered (replaced wholesale) by `play_original`; removed per clip once its
// current-params render hits; cleared by `handle_stop`.
// Ordering: registration happens BEFORE SeekSec / UpdateTimeline / SetPlaying are enqueued.

pub fn global_pad_suppressed_clips() -> &'static Mutex<HashSet<String>> {
    static PAD_SUPPRESSED_CLIPS: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    PAD_SUPPRESSED_CLIPS.get_or_init(|| Mutex::new(HashSet::new()))
}

pub fn set_pad_suppressed_clips<I>(clip_ids: I)
where
    I: IntoIterator<Item = String>,
{
    let mut set = global_pad_suppressed_clips().lock_or_recover();
    *set = clip_ids.into_iter().collect();
}

/// `build_snapshot`: whether the pad is forbidden for this clip while its render is pending.
pub fn is_pad_suppressed(clip_id: &str) -> bool {
    global_pad_suppressed_clips()
        .lock_or_recover()
        .contains(clip_id)
}

/// `build_snapshot`: the clip's current-params render is ready; lifts its pad suppression.
pub fn remove_pad_suppressed_clip(clip_id: &str) {
    let mut set = global_pad_suppressed_clips().lock_or_recover();
    set.remove(clip_id);
}

pub fn clear_pad_suppressed_clips() {
    let mut set = global_pad_suppressed_clips().lock_or_recover();
    set.clear();
}

// --- Render pipeline fingerprint ---

/// Render pipeline fingerprint. Bump it on any change that makes the same inputs produce
/// different PCM; it is mixed into the render key and recorded again in the disk cache header
/// (mismatch discards the file). Per-version history: see the docs page.
pub const RENDER_PIPELINE_VERSION: u32 = 11;

/// Input set of [`compute_rendered_clip_hash`]. A struct rather than positional arguments so
/// callers fill fields by name (a misordered argument would silently yield a wrong hash).
#[derive(Debug, Clone, Copy)]
pub struct RenderedClipHashInput<'a> {
    pub clip_id: &'a str,
    pub source_path: &'a str,
    /// Source file mtime (Unix seconds, runtime metadata, not persisted).
    pub source_file_mtime: Option<u64>,
    /// Source content fingerprint (head+tail+size, persisted with the project).
    pub source_file_fingerprint: Option<u64>,
    pub active_take_id: Option<&'a str>,
    /// Renderer id (world_vocoder / nsf_hifigan_onnx / vslib).
    pub renderer_id: &'a str,
    pub start_frame: u64,
    pub end_frame: u64,
    pub sample_rate: u32,
    pub playback_rate: f64,
    /// Reversed playback (forward and reverse outputs differ for the same window).
    pub reversed: bool,
    pub loop_enabled: bool,
    /// Channel mode (0..=4, matches REAPER CHANMODE); conditions the render input, so it must
    /// be hashed.
    pub channel_mode: i32,
    /// Quantized source window `(source_start_sec*1000, source_end_sec*1000)`.
    pub source_range_q: (i64, i64),
    pub pitch_edit: &'a [f32],
    pub pitch_orig: Option<&'a [f32]>,
    pub frame_period_ms: f64,
    pub extra_curves: &'a std::collections::HashMap<String, Vec<f32>>,
    pub extra_params: &'a std::collections::HashMap<String, f64>,
    pub formant_morph: Option<&'a crate::state::ClipFormantMorph>,
    pub input_pitch_curve: Option<&'a [f32]>,
    /// Compose switch of the track: decides whether the processor chain runs and whether
    /// external pre-stretch is skipped (see `pitch_editing::processor_should_handle_stretch`).
    pub compose_enabled: bool,
    /// Signature of the effective scale (project scale + tempo-map segment scales); child
    /// pitch/formant offsets are quantized by it (`apply_child_pitch_offset_to_midi`).
    pub scale_signature: &'a str,
    /// Source file size (bytes). Narrows false hits when a same-size file replaces the source
    /// within the same mtime second and the project has no fingerprint (old projects).
    pub source_file_size: Option<u64>,
}

/// Which inputs to exclude when computing the render key. Diagnostics only (production always
/// uses everything): recomputing without one input and finding a disk entry pinpoints drift.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HashExclusions {
    /// Exclude the original pitch curve (`pitch_orig`, most prone to cross-session jitter).
    pub pitch_orig: bool,
    pub input_pitch_curve: bool,
    /// Exclude global stretch settings (default algorithm / HiFiGAN mel stretch switch).
    pub stretch_settings: bool,
    /// Exclude source identity (mtime / content fingerprint / file size).
    pub source_identity: bool,
}

impl HashExclusions {
    pub const NONE: HashExclusions = HashExclusions {
        pitch_orig: false,
        input_pitch_curve: false,
        stretch_settings: false,
        source_identity: false,
    };

    /// Diagnostic candidates, each excluding one item: `(label, exclusion set)`. Labels go to
    /// the log, so they match the field names.
    pub const DIAGNOSTIC_CANDIDATES: [(&'static str, HashExclusions); 4] = [
        (
            "pitch_orig",
            HashExclusions {
                pitch_orig: true,
                ..HashExclusions::NONE
            },
        ),
        (
            "input_pitch_curve",
            HashExclusions {
                input_pitch_curve: true,
                ..HashExclusions::NONE
            },
        ),
        (
            "stretch_settings",
            HashExclusions {
                stretch_settings: true,
                ..HashExclusions::NONE
            },
        ),
        (
            "source_identity",
            HashExclusions {
                source_identity: true,
                ..HashExclusions::NONE
            },
        ),
    ];
}

/// Computes the whole-clip render parameter hash (core of the render cache key).
///
/// Contract: any new render input must be added here; every input (clip id, source identity,
/// active take, renderer, pipeline fingerprint, frame range, sample rate, rate, reverse,
/// loop, source window, stretch settings, frame period, curves, params, formant morph,
/// render-input pitch curve) must change the hash when it changes.
pub fn compute_rendered_clip_hash(input: &RenderedClipHashInput<'_>) -> u64 {
    compute_rendered_clip_hash_excluding(input, HashExclusions::NONE)
}

/// Exclusion variant of [`compute_rendered_clip_hash`], for miss-attribution diagnostics only
/// (see [`HashExclusions`]); production passes [`HashExclusions::NONE`]. A parameter rather
/// than a copy, because two copies of the key logic would drift.
pub fn compute_rendered_clip_hash_excluding(
    input: &RenderedClipHashInput<'_>,
    exclusions: HashExclusions,
) -> u64 {
    let RenderedClipHashInput {
        clip_id,
        source_path,
        source_file_mtime,
        source_file_fingerprint,
        active_take_id,
        renderer_id,
        start_frame,
        end_frame,
        sample_rate: sr,
        playback_rate,
        reversed,
        loop_enabled,
        channel_mode,
        source_range_q,
        pitch_edit,
        pitch_orig,
        frame_period_ms,
        extra_curves,
        extra_params,
        formant_morph,
        input_pitch_curve,
        compose_enabled,
        scale_signature,
        source_file_size,
    } = *input;

    // Excluded optional inputs are simply emptied, so the mixing code stays identical to the
    // full path (no missed guards; what makes the diagnostic trustworthy).
    let pitch_orig = if exclusions.pitch_orig {
        None
    } else {
        pitch_orig
    };
    let input_pitch_curve = if exclusions.input_pitch_curve {
        None
    } else {
        input_pitch_curve
    };
    let (source_file_mtime, source_file_fingerprint, source_file_size) =
        if exclusions.source_identity {
            (None, None, None)
        } else {
            (source_file_mtime, source_file_fingerprint, source_file_size)
        };

    let mut h: u64 = 14695981039346656037u64;

    fn include_rendered_extra_curve(_renderer_id: &str, param_id: &str) -> bool {
        // Common volume/pan/dyn are applied at the mix stage; changing them must not trigger a
        // re-render. No processor bakes them in any more.
        if crate::renderer::common_params::is_common_mix_param(param_id) {
            return false;
        }
        // nsf-hifigan breath is post-render processing (previewed through `breath_noise_stereo` +
        // `audio_engine/mix.rs`); hashing it would re-synthesize on every curve drag.
        // `hifigan_tension` / `hifigan_growl` are NOT excluded: they live inside the vocoder's
        // harmonic branch (`audio/rd_tension.rs`, `audio/growl.rs`) and must be hashed.
        !(_renderer_id == "nsf_hifigan_onnx" && matches!(param_id, "breath_gain"))
    }

    macro_rules! mix_bytes {
        ($bytes:expr) => {
            for &b in $bytes {
                h ^= b as u64;
                h = h.wrapping_mul(1099511628211u64);
            }
        };
    }

    mix_bytes!(clip_id.as_bytes());
    mix_bytes!(source_path.as_bytes());
    if let Some(mtime) = source_file_mtime {
        mix_bytes!(&mtime.to_le_bytes());
    }
    // Mix in source_file_fingerprint (head+tail+size): mtime has one-second resolution, so a
    // same-size replacement in the same second would falsely hit. Persisted with the project
    // (no extra I/O); None for old projects can only add misses.
    if let Some(fingerprint) = source_file_fingerprint {
        mix_bytes!(b"src_fingerprint");
        mix_bytes!(&fingerprint.to_le_bytes());
    }
    if let Some(size) = source_file_size {
        mix_bytes!(b"src_size");
        mix_bytes!(&size.to_le_bytes());
    }
    if let Some(take_id) = active_take_id {
        mix_bytes!(b"active_take");
        mix_bytes!(take_id.as_bytes());
    }
    mix_bytes!(renderer_id.as_bytes());
    // Mix in the model file content digest, so replacing the model on disk invalidates old PCM.
    // Computed here (not an argument) because the key is built in two places and both must
    // agree; `cache_identity()` is unusable (needs an ONNX session). Only for renderers that
    // depend on external model files (WORLD is covered by `RENDER_PIPELINE_VERSION`).
    if renderer_id == "nsf_hifigan_onnx" {
        if let Some(digest) = crate::nsf_hifigan_onnx::model_digest_cached() {
            mix_bytes!(b"model_digest");
            mix_bytes!(digest.as_bytes());
        }
    }
    mix_bytes!(b"pipeline");
    mix_bytes!(&RENDER_PIPELINE_VERSION.to_le_bytes());
    mix_bytes!(&start_frame.to_le_bytes());
    mix_bytes!(&end_frame.to_le_bytes());
    mix_bytes!(&sr.to_le_bytes());
    mix_bytes!(&playback_rate.to_bits().to_le_bytes());
    mix_bytes!(&[u8::from(reversed)]);
    mix_bytes!(&[u8::from(loop_enabled)]);
    mix_bytes!(&channel_mode.to_le_bytes());
    mix_bytes!(&source_range_q.0.to_le_bytes());
    mix_bytes!(&source_range_q.1.to_le_bytes());
    mix_bytes!(b"compose");
    mix_bytes!(&[u8::from(compose_enabled)]);
    if !scale_signature.is_empty() {
        mix_bytes!(b"scale");
        mix_bytes!(scale_signature.as_bytes());
    }

    // Mix in stretch settings: with HiFiGAN Mel Stretch on, the processor stretches in the mel
    // domain; off, an external algorithm pre-stretches and rendering runs at rate=1 (the breath
    // noise stem follows too). Switching must invalidate old renders.
    {
        if !exclusions.stretch_settings {
            let stretch = crate::time_stretch::current_runtime_stretch_settings();
            mix_bytes!(b"stretch_settings");
            mix_bytes!(&(stretch.default_algorithm as u32).to_le_bytes());
            mix_bytes!(&[u8::from(stretch.default_hifigan_mel_stretch)]);
            mix_bytes!(&stretch
                .project_algorithm_override
                .map(|a| a as u32)
                .unwrap_or(u32::MAX)
                .to_le_bytes());
            mix_bytes!(&stretch
                .project_hifigan_mel_stretch_override
                .map(u8::from)
                .unwrap_or(u8::MAX)
                .to_le_bytes());
        }
    }

    // Mix in the analysis frame period (quantized to 0.001 ms, same convention as the pitch
    // analysis key). It drives the vocoder frame step; without it, equal slice boundaries
    // would hide a period change and return stale audio.
    mix_bytes!(b"frame_period_ms");
    mix_bytes!(
        &crate::pitch_analysis::quantize_u32(frame_period_ms.max(0.1), 1000.0).to_le_bytes()
    );

    let fp = frame_period_ms.max(0.1);
    let start_sec = start_frame as f64 / sr.max(1) as f64;
    let end_sec = end_frame as f64 / sr.max(1) as f64;
    let start_idx = ((start_sec * 1000.0) / fp).floor().max(0.0) as usize;
    let end_idx = ((end_sec * 1000.0) / fp).ceil().max(0.0) as usize;

    let lo = start_idx.min(pitch_edit.len());
    let hi = end_idx.min(pitch_edit.len());
    for &v in &pitch_edit[lo..hi] {
        mix_bytes!(&v.to_bits().to_le_bytes());
    }

    if let Some(pitch_orig) = pitch_orig {
        mix_bytes!(b"pitch_orig");
        let orig_lo = start_idx.min(pitch_orig.len());
        let orig_hi = end_idx.min(pitch_orig.len());
        for &v in &pitch_orig[orig_lo..orig_hi] {
            mix_bytes!(&v.to_bits().to_le_bytes());
        }
    }

    if let Some(curve) = input_pitch_curve {
        mix_bytes!(b"input_pitch_curve");
        for &v in curve {
            mix_bytes!(&v.to_bits().to_le_bytes());
        }
    }

    let mut sorted_curves: Vec<(&String, &[f32])> = extra_curves
        .iter()
        .map(|(k, v)| (k, v.as_slice()))
        .collect();
    sorted_curves.sort_by_key(|(k, _)| k.as_str());
    for (k, v) in sorted_curves {
        if !include_rendered_extra_curve(renderer_id, k) {
            continue;
        }
        mix_bytes!(k.as_bytes());
        let curve_lo = start_idx.min(v.len());
        let curve_hi = end_idx.min(v.len());
        for &val in &v[curve_lo..curve_hi] {
            mix_bytes!(&val.to_bits().to_le_bytes());
        }
        // The clip-level hash feeds the disk render cache: a missed hold-last tail would keep
        // hitting after restart (see `mix_hold_last_tail!`).
        mix_hold_last_tail!(h, k.as_str(), v, start_idx, end_idx);
    }

    let mut sorted_params: Vec<(&String, &f64)> = extra_params.iter().collect();
    sorted_params.sort_by_key(|(k, _)| k.as_str());
    for (k, v) in sorted_params {
        mix_bytes!(k.as_bytes());
        mix_bytes!(&v.to_le_bytes());
    }

    if let Some(formant) = formant_morph {
        mix_bytes!(b"clip_formant_morph");
        mix_bytes!(&[u8::from(formant.enabled)]);
        // Quantize before hashing to absorb raw-bit jitter (round trips / state rebuilds), same
        // granularity as `formant_cache.rs::make_formant_cache_key`:
        //   - target_f1_hz / target_f2_hz: 0.1 Hz steps
        //   - strength:                    0.001 steps
        let f1_q: i64 = (formant.target_f1_hz * 10.0).round() as i64;
        let f2_q: i64 = (formant.target_f2_hz * 10.0).round() as i64;
        let st_q: i64 = (formant.strength * 1000.0).round() as i64;
        mix_bytes!(&f1_q.to_le_bytes());
        mix_bytes!(&f2_q.to_le_bytes());
        mix_bytes!(&st_q.to_le_bytes());
    }

    h
}

pub fn compute_breath_noise_hash(input: &RenderedClipHashInput<'_>) -> u64 {
    // The breath noise stem is independent of parameters that only act on the harmonic part,
    // so they are excluded (the stem is reused, saving one HNSEP):
    // - curve-level `formant_shift_cents`, clip-level `formant_morph` (harmonic mel only)
    // - `hifigan_tension` (Rd tension) and `hifigan_growl` (GRWC): harmonic branch only
    // HNSEP output depends only on the source audio, even though tension is in the render key.
    let filtered_curves: std::collections::HashMap<String, Vec<f32>> = input
        .extra_curves
        .iter()
        .filter(|(k, _)| {
            !matches!(
                k.as_str(),
                "formant_shift_cents" | "hifigan_tension" | "hifigan_growl"
            )
        })
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    compute_rendered_clip_hash(&RenderedClipHashInput {
        extra_curves: &filtered_curves,
        input_pitch_curve: None,
        // Excluding curves is not enough: clip-level morph also acts on harmonics only.
        formant_morph: None,
        ..*input
    })
}

// --- Breath noise cache (reusable across formant changes, avoids repeated HNSEP) ---

/// Key of the breath noise cache: the base hash without formant (curve-level
/// `formant_shift_cents` and clip-level `formant_morph` are excluded; see
/// `compute_breath_noise_hash`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BreathNoiseCacheKey {
    pub clip_id: String,
    /// Same as RenderedClipCacheKey.param_hash (without curve-level and clip-level formant).
    pub param_hash: u64,
}

#[derive(Debug, Clone)]
pub struct BreathNoiseCacheEntry {
    pub noise_stereo: Arc<Vec<f32>>,
    pub frames: u64,
    pub sample_rate: u32,
}

/// Separate byte-budgeted LRU cache for breath noise. `breath_noise_stereo` is unaffected by
/// formant, so formant-only changes reuse the stem and skip the second `render_variant`.
pub struct BreathNoiseCache {
    inner: ByteBudgetCache<BreathNoiseCacheKey, BreathNoiseCacheEntry>,
}

impl BreathNoiseCache {
    pub fn new(capacity: usize, budget_bytes: u64) -> Self {
        Self {
            inner: ByteBudgetCache::new(capacity, budget_bytes),
        }
    }

    pub fn get(&mut self, key: &BreathNoiseCacheKey) -> Option<&BreathNoiseCacheEntry> {
        self.inner.get(key)
    }

    pub fn insert(&mut self, key: BreathNoiseCacheKey, entry: BreathNoiseCacheEntry) {
        let weight = entry.noise_stereo.len() as u64 * 4;
        self.inner.insert(key, entry, weight);
    }

    pub fn invalidate(&mut self, clip_id: &str) {
        self.inner.invalidate_where(|k| k.clip_id == clip_id);
    }

    pub fn len(&self) -> usize {
        self.inner.len()
    }

    pub fn ensure_capacity(&mut self, min_capacity: usize) {
        self.inner.ensure_capacity(min_capacity);
    }

    pub fn total_bytes(&self) -> u64 {
        self.inner.total_bytes()
    }
}

static GLOBAL_BREATH_NOISE_CACHE: OnceLock<Mutex<BreathNoiseCache>> = OnceLock::new();

pub fn global_breath_noise_cache() -> &'static Mutex<BreathNoiseCache> {
    GLOBAL_BREATH_NOISE_CACHE.get_or_init(|| {
        let budget = crate::byte_budget_cache::env_cache_budget_bytes() / 8;
        Mutex::new(BreathNoiseCache::new(rendered_clip_capacity(), budget))
    })
}

/// Invalidates all render caches of a clip (RenderedClipCache + BreathNoiseCache; the chunk
/// cache invalidates naturally through its hash). Call when pitch_edit or other synthesis
/// parameters change. Prints diagnostic logs.
pub fn invalidate_clip_all_caches(clip_id: &str) {
    // Remove the pending key first: the only invalidation point of the key map (else the snapshot
    // hits stale PCM through the old key).
    crate::synth_clip_cache::remove_pending_rendered_key(clip_id);

    {
        let mut cache = global_rendered_clip_cache().lock_or_recover();
        let before = cache.len();
        cache.invalidate(clip_id);
        if cache.len() < before {
            debug_eprintln!(
                "[cache:invalidate] clip_id={} RenderedClipCache invalidated (had {} entries)",
                clip_id,
                before
            );
        }
    }

    {
        let mut cache = global_breath_noise_cache().lock_or_recover();
        let before = cache.len();
        cache.invalidate(clip_id);
        if cache.len() < before {
            debug_eprintln!(
                "[cache:invalidate] clip_id={} BreathNoiseCache invalidated",
                clip_id
            );
        }
    }

    {
        let mut map = global_pending_rendered_keys().lock_or_recover();
        if map.remove(clip_id).is_some() {
            debug_eprintln!(
                "[cache:invalidate] clip_id={} pending_rendered_key removed",
                clip_id
            );
        }
    }

    // Invalidate the HiFiGAN inference chunk cache (stale once the source file is replaced).
    crate::renderer::hifigan::invalidate_chunk_cache_for_clip(clip_id);

    debug_eprintln!(
        "[cache:invalidate] clip_id={} all caches invalidated",
        clip_id
    );
}

/// "Soft" invalidation for pitch edits: drops the stale `pending_rendered_keys` binding but
/// keeps `RenderedClipCache` (its key already contains all render parameters, the last render
/// serves as a seamless pad, and false invalidations must not destroy current renders).
pub fn invalidate_clip_for_pitch_edit(clip_id: &str) {
    crate::synth_clip_cache::remove_pending_rendered_key(clip_id);

    debug_eprintln!(
        "[cache:invalidate] clip_id={clip_id} pitch_edit invalidated (pending keys cleared, rendered cache kept)"
    );
    {
        let mut map = global_pending_rendered_keys().lock_or_recover();
        map.remove(clip_id);
    }
    // NOTE: do not invalidate RenderedClipCache; see the doc comment above.
}

/// Pad identity check: when both the entry and the clip's active take are known they must
/// match; if either is unknown, stay permissive.
fn take_identity_matches(entry_take: Option<&str>, active_take: Option<&str>) -> bool {
    match (entry_take, active_take) {
        (Some(a), Some(b)) => a == b,
        _ => true,
    }
}

/// Returns the clip's most recent successful whole-clip render (used as a pad). Renders of
/// another take (given `active_take_id`) must not be used as a pad.
pub fn get_latest_rendered_pcm(
    clip_id: &str,
    active_take_id: Option<&str>,
    expected_frames: Option<u64>,
) -> Option<(Arc<Vec<f32>>, Option<Arc<Vec<f32>>>)> {
    let cache = global_rendered_clip_cache().lock_or_recover();
    let entry = cache
        .inner
        .iter()
        .find(|(k, v)| {
            k.clip_id == clip_id
                && take_identity_matches(v.rendered_take_id.as_deref(), active_take_id)
                // Length guard: a pad is only valid for "same audio, params just changed", so
                // frame counts must match; otherwise it is another window's audio. Compare
                // `pcm_stereo.len()/2`, not the declared `frames` field (no enforced relation).
                && expected_frames.is_none_or(|want| v.pcm_stereo.len() / 2 == want as usize)
        })
        .map(|(_, v)| v)?;
    Some((entry.pcm_stereo.clone(), entry.breath_noise_stereo.clone()))
}

#[cfg(test)]
mod tests;
