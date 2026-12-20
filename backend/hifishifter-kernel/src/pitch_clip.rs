//! Per-clip pitch + level analysis: result cache, scheduling, content key and trim/resample.
//!
//! Design notes: docs/backend/hifishifter-kernel/pitch_clip.md

use crate::byte_budget_cache::ByteBudgetCache;
use crate::state::{Clip, TimelineState};
use crate::sync::MutexExt;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering as AtomicOrdering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::Instant;

/// Maximum concurrency of the pitch analysis worker pool (bounded by the shared FCPE session lock).
const PITCH_ANALYSIS_WORKER_CAP: usize = 4;

// -- Global clip pitch analysis progress --

/// Progress of the current batch (polled by the frontend).
#[derive(Debug, Clone, Default)]
pub struct ClipPitchBatchProgress {
    pub current_clip_name: Option<String>,
    pub completed_clips: u32,
    pub total_clips: u32,
    /// Overall progress, 0.0..1.0.
    pub progress: f32,
}

struct GlobalBatchState {
    total_clips: AtomicU32,
    completed_clips: AtomicU32,
    current_clip_name: Mutex<Option<String>>,
}

impl GlobalBatchState {
    fn new() -> Self {
        Self {
            total_clips: AtomicU32::new(0),
            completed_clips: AtomicU32::new(0),
            current_clip_name: Mutex::new(None),
        }
    }

    fn reset(&self, total: u32) {
        self.total_clips.store(total, AtomicOrdering::Relaxed);
        self.completed_clips.store(0, AtomicOrdering::Relaxed);
        if let Ok(mut g) = self.current_clip_name.lock() {
            *g = None;
        }
    }

    fn set_current(&self, name: Option<String>) {
        if let Ok(mut g) = self.current_clip_name.lock() {
            *g = name;
        }
    }

    fn complete_one(&self) -> u32 {
        self.completed_clips.fetch_add(1, AtomicOrdering::Relaxed) + 1
    }

    fn snapshot(&self) -> ClipPitchBatchProgress {
        let total = self.total_clips.load(AtomicOrdering::Relaxed);
        let completed = self.completed_clips.load(AtomicOrdering::Relaxed);
        let current = self.current_clip_name.lock().ok().and_then(|g| g.clone());
        let progress = if total == 0 {
            0.0
        } else {
            (completed as f32 / total as f32).clamp(0.0, 1.0)
        };
        ClipPitchBatchProgress {
            current_clip_name: current,
            completed_clips: completed,
            total_clips: total,
            progress,
        }
    }
}

static GLOBAL_BATCH_STATE: OnceLock<GlobalBatchState> = OnceLock::new();

fn global_batch_state() -> &'static GlobalBatchState {
    GLOBAL_BATCH_STATE.get_or_init(GlobalBatchState::new)
}

/// Batch progress for the `get_pitch_analysis_progress` command.
pub fn get_clip_pitch_batch_progress() -> Option<ClipPitchBatchProgress> {
    let s = global_batch_state().snapshot();
    if s.total_clips == 0 {
        None
    } else {
        Some(s)
    }
}

#[derive(Debug, Clone)]
struct ClipPitchKey {
    key: String,
    frame_period_ms: f64,
    sample_rate: u32,
}

#[derive(Debug, Clone)]
pub struct CachedClipPitch {
    pub key: String,
    /// Per-frame MIDI pitch of the full source audio (0 = silent frame). Empty when FCPE is
    /// unavailable: treat it as "no pitch data".
    pub midi: Vec<f32>,
    /// Per-frame level of the full source audio (f32 linear, 1.0 = digital full scale), at the
    /// frame rate of `midi`; produced regardless of FCPE availability (DYN baseline).
    pub level: Vec<f32>,
}

/// Analysis result of one decode: `midi` is empty when FCPE is unavailable or fails.
pub struct ClipPitchAnalysis {
    pub midi: Vec<f32>,
    pub level: Vec<f32>,
}

// -- Result cache --
// Each entry is the pitch + level curve of a whole source file, bounded by entry count and
// bytes; it must be a true LRU (see the design notes page).
static GLOBAL_CLIP_PITCH_CACHE: OnceLock<Mutex<ClipPitchByteCache>> = OnceLock::new();
static GLOBAL_CLIP_PITCH_INFLIGHT: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
static CLIP_PITCH_CACHE_MAX_ENTRIES: OnceLock<usize> = OnceLock::new();
static CLIP_PITCH_CACHE_BUDGET_BYTES: OnceLock<u64> = OnceLock::new();

const DEFAULT_CLIP_PITCH_CACHE_MAX_ENTRIES: usize = 4096;
/// Default byte budget: 1/16 of the PCM budget (1 GB -> 64 MB).
const CLIP_PITCH_CACHE_BUDGET_DIVISOR: u64 = 16;
/// Stand-in capacity for `HIFISHIFTER_CLIP_PITCH_CACHE_MAX_ENTRIES=0` ("unlimited"); the byte
/// budget is the real bound.
const UNBOUNDED_ENTRY_CAPACITY: usize = 1 << 20;

fn clip_pitch_cache_max_entries() -> usize {
    *CLIP_PITCH_CACHE_MAX_ENTRIES.get_or_init(|| {
        match std::env::var("HIFISHIFTER_CLIP_PITCH_CACHE_MAX_ENTRIES")
            .ok()
            .and_then(|raw| raw.trim().parse::<usize>().ok())
        {
            Some(0) => UNBOUNDED_ENTRY_CAPACITY,
            Some(v) => v.max(1),
            None => DEFAULT_CLIP_PITCH_CACHE_MAX_ENTRIES,
        }
    })
}

/// Entry-count limit for reporting (`None` = unlimited).
pub fn clip_pitch_cache_entry_limit() -> Option<usize> {
    let cap = clip_pitch_cache_max_entries();
    if cap >= UNBOUNDED_ENTRY_CAPACITY {
        None
    } else {
        Some(cap)
    }
}

fn clip_pitch_cache_budget_bytes() -> u64 {
    *CLIP_PITCH_CACHE_BUDGET_BYTES.get_or_init(|| {
        let mb = std::env::var("HIFISHIFTER_PITCH_CACHE_BUDGET_MB")
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .filter(|v| *v > 0);
        match mb {
            Some(mb) => mb.saturating_mul(1024 * 1024),
            None => (crate::byte_budget_cache::env_cache_budget_bytes()
                / CLIP_PITCH_CACHE_BUDGET_DIVISOR)
                .max(1024 * 1024),
        }
    })
}

/// Cache entry weight in bytes.
fn cached_pitch_bytes(entry: &CachedClipPitch) -> u64 {
    ((entry.midi.len() + entry.level.len()) as u64)
        .saturating_mul(std::mem::size_of::<f32>() as u64)
        .saturating_add(entry.key.len() as u64)
}

type ClipPitchByteCache = ByteBudgetCache<String, CachedClipPitch>;

pub fn global_cache() -> &'static Mutex<ClipPitchByteCache> {
    GLOBAL_CLIP_PITCH_CACHE.get_or_init(|| {
        Mutex::new(ByteBudgetCache::new(
            clip_pitch_cache_max_entries(),
            clip_pitch_cache_budget_bytes(),
        ))
    })
}

fn global_inflight() -> &'static Mutex<HashSet<String>> {
    GLOBAL_CLIP_PITCH_INFLIGHT.get_or_init(|| Mutex::new(HashSet::new()))
}

// -- Analysis generation: lets in-flight analysis threads give up after a project switch --
// Cancellation is cooperative: threads compare the generation before the cache write and
// discard stale results (see the design notes page).
static PITCH_GENERATION: AtomicU64 = AtomicU64::new(0);

/// Bump the analysis generation: started threads drop their result at the next checkpoint.
pub fn bump_pitch_generation() -> u64 {
    PITCH_GENERATION.fetch_add(1, AtomicOrdering::AcqRel) + 1
}

/// Current analysis generation.
pub fn current_pitch_generation() -> u64 {
    PITCH_GENERATION.load(AtomicOrdering::Acquire)
}

fn release_inflight(key: &str) {
    let mut set = global_inflight().lock_or_recover();
    set.remove(key);
}

/// Memory snapshot of the pitch analysis state (diagnostics).
#[derive(Debug, Clone, Copy, Default)]
pub struct PitchCacheMemoryStats {
    /// One entry = the full curve of one source file.
    pub entries: usize,
    pub total_bytes: u64,
    pub largest_entry_bytes: u64,
    pub inflight: usize,
}

/// Estimated resident memory of the pitch analysis cache.
pub fn pitch_cache_memory_stats() -> PitchCacheMemoryStats {
    let mut stats = PitchCacheMemoryStats::default();
    if let Ok(cache) = global_cache().lock() {
        stats.entries = cache.len();
        stats.total_bytes = cache.total_bytes();
        for (_, entry) in cache.iter() {
            stats.largest_entry_bytes = stats.largest_entry_bytes.max(cached_pitch_bytes(entry));
        }
    }
    if let Ok(set) = global_inflight().lock() {
        stats.inflight = set.len();
    }
    stats
}

/// Clear all process-level pitch analysis state; returns the bumped generation. Call when
/// creating/opening a project. Order matters: bump the generation first so in-flight threads
/// give up instead of writing old results back after the clear.
pub fn clear_pitch_analysis_state() -> u64 {
    let generation = bump_pitch_generation();

    if let Ok(mut cache) = global_cache().lock() {
        cache.clear();
    }
    if let Ok(mut set) = global_inflight().lock() {
        set.clear();
        set.shrink_to_fit();
    }
    if let Ok(mut set) = global_unproducible().lock() {
        set.clear();
        set.shrink_to_fit();
    }
    if let Ok(mut sig) = global_file_sig_cache().lock() {
        sig.clear();
        sig.shrink_to_fit();
    }
    global_batch_state().reset(0);

    generation
}

fn hz_to_midi(hz: f64) -> f32 {
    if !(hz.is_finite() && hz > 1e-6) {
        return 0.0;
    }
    let midi = 69.0 + 12.0 * (hz / 440.0).log2();
    if midi.is_finite() {
        midi as f32
    } else {
        0.0
    }
}

/// Per-frame original level analysis (source of DYN's `dyn_orig`): window 20 ms, **peak**
/// (`max|x|`), 1.0 = 0 dBFS, frame count `ceil(frames * 1000 / (sample_rate * fp_ms))`. The time
/// grid uses real division, never a rounded hop (see the design notes page).
pub fn compute_frame_levels(mono: &[f32], sample_rate: u32, frame_period_ms: f64) -> Vec<f32> {
    const WINDOW_MS: f64 = 20.0;
    let fp = frame_period_ms.max(0.1);
    let sr = sample_rate.max(1) as f64;
    if mono.is_empty() {
        return Vec::new();
    }
    // Real-valued hop (samples/frame): the sole source of the time grid, never rounded.
    let hop_samples_f = (fp / 1000.0) * sr;
    let window_samples = (((WINDOW_MS / 1000.0) * sr).round() as usize).max(1);
    // Frame count = ceil(samples / real hop); do not round the hop first (a 40 s clip would
    // gain 19 frames). A relative epsilon absorbs float residue so exact multiples add no frame.
    let total_hops = (((mono.len() as f64) / hop_samples_f) - 1e-9)
        .ceil()
        .max(1.0) as usize;

    // Window max|x| via a monotonic queue in one linear scan; it stores `(index, |x|)` to avoid
    // a full-length `|x|` copy.
    let mut out = Vec::with_capacity(total_hops);
    let mut deque: std::collections::VecDeque<(usize, f64)> = std::collections::VecDeque::new();
    let mut next_push: usize = 0;

    for hop in 0..total_hops {
        // Frame center = hop x real hop length: no accumulated rounding error.
        let center = hop as f64 * hop_samples_f + hop_samples_f * 0.5;
        let start = (center - window_samples as f64 * 0.5).max(0.0) as usize;
        let end = ((center + window_samples as f64 * 0.5) as usize).min(mono.len());
        if end <= start {
            out.push(0.0);
            continue;
        }
        // Advance the right end of the queue to `end` (kept decreasing).
        while next_push < end {
            let a = (mono[next_push] as f64).abs();
            let v = if a.is_finite() { a } else { 0.0 };
            while let Some(&(_, back_v)) = deque.back() {
                if back_v <= v {
                    deque.pop_back();
                } else {
                    break;
                }
            }
            deque.push_back((next_push, v));
            next_push += 1;
        }
        // Pop indices that slid out of the window's left end.
        while let Some(&(front, _)) = deque.front() {
            if front < start {
                deque.pop_front();
            } else {
                break;
            }
        }
        let peak = deque.front().map(|&(_, v)| v).unwrap_or(0.0);
        out.push(if peak.is_finite() { peak as f32 } else { 0.0 });
    }
    out
}

/// Align the f0 curve to the level curve's frame grid (the level wins: its count is defined by
/// the real sample count, see [`compute_frame_levels`]). Returns `Some((original, aligned))`
/// when it changed anything.
pub fn align_to_level_grid(midi: &mut Vec<f32>, level_frames: usize) -> Option<(usize, usize)> {
    if midi.is_empty() || midi.len() == level_frames {
        return None;
    }
    let before = midi.len();
    if before < level_frames {
        // Pad 0 = "no F0 in this frame" (how the detector itself expresses silence).
        midi.resize(level_frames, 0.0);
    } else {
        midi.truncate(level_frames);
    }
    Some((before, level_frames))
}

fn quantize_u32(x: f64, scale: f64) -> u32 {
    if !x.is_finite() {
        return 0;
    }
    let v = (x * scale).round();
    if v <= 0.0 {
        0
    } else if v > (u32::MAX as f64) {
        u32::MAX
    } else {
        v as u32
    }
}

// -- file_sig cache (10 s TTL, avoids filesystem I/O on every UpdateTimeline) --

struct FileSigEntry {
    sig: (u64, u64),
    fetched_at: Instant,
}

static GLOBAL_FILE_SIG_CACHE: OnceLock<Mutex<HashMap<PathBuf, FileSigEntry>>> = OnceLock::new();

fn global_file_sig_cache() -> &'static Mutex<HashMap<PathBuf, FileSigEntry>> {
    GLOBAL_FILE_SIG_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// File signature (len_bytes, modified_ms), cached for 10 s to avoid frequent filesystem I/O.
fn file_sig(path: &Path) -> (u64, u64) {
    const TTL_SECS: u64 = 10;
    let path_buf = path.to_path_buf();

    // Check the cache first.
    {
        let cache = global_file_sig_cache().lock_or_recover();
        if let Some(entry) = cache.get(&path_buf) {
            if entry.fetched_at.elapsed().as_secs() < TTL_SECS {
                return entry.sig;
            }
        }
    }

    // Cache miss or expired: do the real I/O.
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(_) => {
            // File missing: cache (0,0) and return.
            let mut cache = global_file_sig_cache().lock_or_recover();
            cache.insert(
                path_buf,
                FileSigEntry {
                    sig: (0, 0),
                    fetched_at: Instant::now(),
                },
            );
            return (0, 0);
        }
    };
    let len = meta.len();
    let mtime_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let sig = (len, mtime_ms);

    let mut cache = global_file_sig_cache().lock_or_recover();
    cache.insert(
        path_buf,
        FileSigEntry {
            sig,
            fetched_at: Instant::now(),
        },
    );
    sig
}

/// Whether the file exists, reusing the file_sig cache (len > 0 means it exists).
fn file_exists_cached(path: &Path) -> bool {
    let (len, _) = file_sig(path);
    len > 0
}

/// Whether the clip's media reference is a **really readable file** (in the render view
/// `source_path` may be an ARA `persistentID`, not a path). Shares the scheduler's 10 s cache.
pub fn source_path_is_readable(path: &str) -> bool {
    !path.is_empty() && file_exists_cached(Path::new(path))
}

fn resample_curve_linear(values: &[f32], out_len: usize) -> Vec<f32> {
    if out_len == 0 {
        return vec![];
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
    let mut out = vec![0.0f32; out_len];
    for (of, out_v) in out.iter_mut().enumerate() {
        let t_in = (of as f64) * scale;
        let i0 = t_in.floor() as usize;
        let i1 = (i0 + 1).min(in_len - 1);
        let frac = (t_in - (i0 as f64)) as f32;
        let a = values[i0];
        let b = values[i1];
        *out_v = a + (b - a) * frac;
    }
    out
}

/// The **content key** of this clip, computed from one identity ([`ClipContentIdentity`]), never
/// from view-dependent clip fields. A zero-length clip returns `None` (nothing to analyze).
fn clip_pitch_key(clip: &Clip, frame_period_ms: f64) -> Option<ClipPitchKey> {
    let identity = clip.resolved_content_identity()?;
    let clip_timeline_len_sec = clip.length_sec.max(0.0);
    if !(clip_timeline_len_sec.is_finite() && clip_timeline_len_sec > 0.0) {
        return None;
    }
    Some(content_pitch_key(&identity, frame_period_ms))
}

/// The single authority of content generations (token -> generation), written by publishers
/// (ARA model / Capture) when content changes generation.
static CONTENT_GENERATIONS: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();

fn content_generations() -> &'static Mutex<HashMap<String, u64>> {
    CONTENT_GENERATIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// A publisher declares "this content token changed generation". Publishers only.
pub fn note_content_generation(token: &str, generation: u64) {
    let mut table = content_generations().lock_or_recover();
    // Bounded: above 4096 tokens the table is cleared (cost: one re-analysis per source).
    if table.len() >= 4096 && !table.contains_key(token) {
        table.clear();
    }
    table.insert(token.to_owned(), generation);
}

/// Current generation of a content token (0 = never declared).
pub fn content_generation(token: &str) -> u64 {
    content_generations()
        .lock_or_recover()
        .get(token)
        .copied()
        .unwrap_or(0)
}

/// Identity to key: the only key construction point; to change the key composition, change
/// only this. The key is a readable string, not a hash (so content generations can evict by
/// token prefix, and key mismatches are diagnosable): see the design notes page.
const CONTENT_KEY_NAMESPACE: &str = "clip_pitch_v6";

fn content_pitch_key(
    identity: &crate::state::ClipContentIdentity,
    frame_period_ms: f64,
) -> ClipPitchKey {
    let fp = frame_period_ms.max(0.1);
    let token = identity.token();
    ClipPitchKey {
        key: format!(
            "{CONTENT_KEY_NAMESPACE}|{token}|{:016x}|{}",
            content_generation(token),
            quantize_u32(fp, 1000.0)
        ),
        frame_period_ms: fp,
        sample_rate: 44100,
    }
}

/// The **reference pitch curve** of a clip pushed to the frontend. `source_window_sec` says which
/// part of the source it describes, so the frontend can tell whether it still matches the clip's
/// window (moving keeps it, trim/stretch changes it).
#[derive(Debug, Clone)]
pub struct ClipPitchCurve {
    pub clip_id: String,
    pub curve_start_sec: f64,
    pub source_window_sec: [f64; 2],
    pub midi_curve: Vec<f32>,
    pub frame_period_ms: f64,
}

/// Whether this clip's `clip_pitch_data` must be re-sent: the visible window changed (compared
/// bitwise); creation and `length_sec`-only changes count too (see the design notes page).
pub fn clip_pitch_data_needs_emit(old: Option<&Clip>, new: &Clip) -> bool {
    old.is_none_or(|old| clip_pitch_emit_key(old) != clip_pitch_emit_key(new))
}

/// Fingerprint (u64) of the facts that decide whether the curve must be re-sent; cheaper than
/// keeping a `Clip` copy.
pub fn clip_pitch_emit_key(clip: &Clip) -> u64 {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"clip_pitch_emit_v1");
    for value in [
        clip.start_sec,
        clip.length_sec,
        clip.source_start_sec,
        clip.source_end_sec,
    ] {
        hasher.update(&value.to_bits().to_le_bytes());
    }
    hasher.update(&(clip.playback_rate as f64).to_bits().to_le_bytes());
    hasher.update(&[
        u8::from(clip.reversed),
        u8::from(clip.loop_enabled),
        u8::from(clip.muted),
        u8::from(clip.midi_fill_gaps),
    ]);
    hasher.update(clip.source_path.as_deref().unwrap_or("").as_bytes());
    hasher.update(&clip.source_file_mtime.unwrap_or(0).to_le_bytes());
    hasher.update(clip.active_take_id.as_deref().unwrap_or("").as_bytes());
    // Pitch reference notes and MIDI Take (None for audio clips).
    if let Some(notes) = clip.midi_note_data.as_ref() {
        hasher.update(&(notes.len() as u64).to_le_bytes());
        for note in notes {
            hasher.update(&note.start_sec.to_bits().to_le_bytes());
            hasher.update(&note.end_sec.to_bits().to_le_bytes());
            hasher.update(&note.note.to_le_bytes());
            hasher.update(&[note.velocity, note.channel]);
        }
    }
    if let Some(take) = clip.midi_take.as_ref() {
        // `MidiTakeData` has no Hash; use its stable JSON form.
        if let Ok(text) = serde_json::to_string(take) {
            hasher.update(text.as_bytes());
        }
    }
    // The first 8 bytes serve as the fingerprint.
    let digest = hasher.finalize();
    u64::from_le_bytes(digest.as_bytes()[..8].try_into().expect("8 bytes"))
}

/// Absolute timeline time (seconds) of frame 0 of the curve: always `start_sec`, unquantized.
/// The frontend must convert it to the project frame `round(start_sec*1000/fp)`, or each clip
/// is off by a sub-frame phase (up to 2.5 ms).
fn curve_start_sec(clip: &crate::state::Clip) -> f64 {
    // Trim uniformly, then send: curve start = clip start on the timeline.
    clip.start_sec.max(0.0)
}

/// Build the clip pitch data to push. rate==1: send in full, curveStartSec = start_sec -
/// source_start_sec (the frontend clips); rate!=1: trim the source range and resample to the
/// clip timeline length, curveStartSec = start_sec.
pub fn build_clip_pitch_curve(
    timeline: &crate::state::TimelineState,
    clip: &Clip,
    frame_period_ms: f64,
) -> Option<ClipPitchCurve> {
    let tl = timeline;
    let root = tl.resolve_root_track_id(&clip.track_id).unwrap_or_default();

    /*
     * 【为什么打**校验后**的窗口】旧实现打的是原始存储字段，于是日志里
     * `src_start=99.211 src_end=99.211` 看起来像一组普通读数，而不像"窗口塌了"。
     * 打消费窗口 + 跨度 + 一个显式的 `ok` 标志，现场一眼就能分辨：
     * 正放的消费窗口由"起点 + 长度 × 速率"派生，因此 `span` 恒等于
     * `len × pr`；不相等就说明这个 clip 的几何本身有问题。
     */
    let (window_start_sec, window_end_sec) = crate::state::clip_playback_window_sec(clip);
    let window_span_sec = window_end_sec - window_start_sec;
    // Trace level: per-clip window readout.
    log::trace!(
        "[pitch:emit] clip_id={} start={:.3}s len={:.3}s window=[{:.3},{:.3}) span={:.3} ok={} pr={:.3} loop={} root={}",
        clip.id,
        clip.start_sec,
        clip.length_sec,
        window_start_sec,
        window_end_sec,
        window_span_sec,
        window_span_sec.abs() > 1e-9,
        clip.playback_rate,
        clip.loop_enabled,
        root,
    );

    // -- Pitch reference path: a plain MIDI Take must not override the original sound --
    if let Some(notes) = clip.pitch_source_notes() {
        let fp = frame_period_ms.max(0.1);
        let clip_len_sec = clip.length_sec.max(0.0);
        let target_frames = ((clip_len_sec * 1000.0) / fp).round().max(1.0) as usize;
        let mut midi_curve = vec![0.0f32; target_frames];

        let pr = clip.playback_rate as f64;
        let pr_valid = if pr.is_finite() && pr > 0.0 { pr } else { 1.0 };
        // Consumption window (non-Loop reverse anchors at se: win=[se-len*r, se], may be out of
        // range, silent outside); note visibility and mirroring are relative to it.
        let src_end = if clip.source_end_sec > 0.0 {
            clip.source_end_sec
        } else {
            // Estimate the source range end from the end time of the last note.
            notes
                .iter()
                .map(|n| n.end_sec)
                .max_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))
                .unwrap_or(clip_len_sec)
                .max(clip_len_sec)
        };
        let src_start = if !clip.loop_enabled && clip.reversed {
            src_end - clip_len_sec * pr_valid
        } else {
            clip.source_start_sec
        };
        let src_total_len = src_end - src_start;

        let clip_visible_frames = target_frames;

        for note in &notes {
            // Loop: wrap notes around the anchor by media duration D (as the audio floor_mod). Do
            // not filter by the window: a split's wrap-around window (start > end) drops all notes.
            if let Some(placement) =
                crate::state::place_note_occurrence_in_loop(clip, note.start_sec, note.end_sec, fp)
            {
                let note_value = note.note;
                for (write_start, write_end) in placement.write_ranges(clip_visible_frames) {
                    for frame in write_start..write_end {
                        let current = midi_curve[frame];
                        if note_value > current || current <= 0.0 {
                            midi_curve[frame] = note_value;
                        }
                    }
                }
                continue;
            }

            if note.end_sec <= src_start || note.start_sec >= src_end {
                continue;
            }
            let rel_start = (note.start_sec - src_start).max(0.0);
            let rel_end = (note.end_sec - src_start).min(src_total_len);
            if rel_end <= rel_start {
                continue;
            }
            // Mirror the note position when reversed.
            let (eff_start, eff_end) = if clip.reversed {
                (
                    (src_total_len - rel_end).max(0.0),
                    (src_total_len - rel_start).min(src_total_len),
                )
            } else {
                (rel_start, rel_end)
            };
            if eff_end <= eff_start {
                continue;
            }
            let note_start_frame = ((eff_start / pr_valid * 1000.0) / fp).round() as usize;
            let note_end_frame = ((eff_end / pr_valid * 1000.0) / fp).round() as usize;
            let note_value = note.note;
            // Non-Loop: single write (Loop is handled by the placement branch above).
            {
                let write_end = note_end_frame.min(target_frames);
                if note_start_frame < write_end {
                    for frame in note_start_frame..write_end {
                        let current = midi_curve[frame];
                        if note_value > current || current <= 0.0 {
                            midi_curve[frame] = note_value;
                        }
                    }
                }
            }
        }

        // Fill the gaps between notes.
        if clip.midi_fill_gaps && target_frames > 0 {
            let first = midi_curve.iter().position(|&v| v > 0.0);
            let last = midi_curve.iter().rposition(|&v| v > 0.0);
            if let (Some(f), Some(l)) = (first, last) {
                if f < l {
                    let mut last_pitch: f32 = 0.0;
                    for i in f..=l {
                        let current = midi_curve[i];
                        if current > 0.0 {
                            last_pitch = current;
                        } else if last_pitch > 0.0 {
                            midi_curve[i] = last_pitch;
                        }
                    }
                }
            }
        }

        let curve_start_sec = curve_start_sec(clip);
        log::trace!(
            "[pitch:emit] clip_id={} (MIDI) → curve_start={:.3}s curve_len={} fp={:.1}ms total_dur={:.3}s",
            clip.id,
            curve_start_sec,
            midi_curve.len(),
            frame_period_ms,
            midi_curve.len() as f64 * frame_period_ms / 1000.0,
        );
        return Some(ClipPitchCurve {
            clip_id: clip.id.clone(),
            curve_start_sec,
            source_window_sec: [window_start_sec, window_end_sec],
            midi_curve,
            frame_period_ms,
        });
    }

    // -- Audio clip path: take the pitch curve from the FCPE cache --
    let Some(cached_midi) = get_clip_pitch_midi_global(clip, frame_period_ms) else {
        // A miss is normal ("analysis not finished yet"); the caller's per-round summary counts it.
        log::trace!("[pitch:emit] clip_id={} → cache miss, skipping", clip.id);
        return None;
    };

    log::trace!(
        "[pitch:emit] clip_id={} cached_midi_len={}",
        clip.id,
        cached_midi.len(),
    );

    // Trim + resample uniformly (at rate==1 the resample is a lossless copy).
    let pr = clip.playback_rate as f64;
    let pr = if pr.is_finite() && pr > 0.0 { pr } else { 1.0 };
    // Non-Loop reverse: pass the real consumption window [se-len*r, se].
    let (trim_src_start, trim_src_end) = crate::state::clip_pitch_trim_window_sec(clip);
    let mut midi_curve = crate::pitch_clip::trim_and_resample_midi(
        &cached_midi,
        frame_period_ms,
        trim_src_start,
        trim_src_end,
        pr,
        clip.length_sec.max(0.0),
        clip.loop_enabled,
        crate::state::clip_source_media_duration_sec(clip),
        clip.reversed && clip.loop_enabled,
    );
    // Non-Loop reverse: trim_and_resample_midi maps an ascending window (contract: the caller
    // flips afterwards). The frontend draws this curve in timeline order, so flip here, as
    // midi_export / assemble_pitch_orig do, or reversed clips mirror the audio.
    if clip.reversed && !clip.loop_enabled {
        midi_curve.reverse();
    }
    let curve_start_sec = curve_start_sec(clip);

    log::trace!(
        "[pitch:emit] clip_id={} → curve_start={:.3}s curve_len={} fp={:.1}ms total_dur={:.3}s",
        clip.id,
        curve_start_sec,
        midi_curve.len(),
        frame_period_ms,
        midi_curve.len() as f64 * frame_period_ms / 1000.0,
    );

    Some(ClipPitchCurve {
        clip_id: clip.id.clone(),
        curve_start_sec,
        source_window_sec: [window_start_sec, window_end_sec],
        midi_curve,
        frame_period_ms,
    })
}

/// Invalidate every cache entry of a **content token** (publisher declared a new generation),
/// including in-flight marks and negative memory.
pub fn invalidate_content_token(token: &str) {
    let prefix = format!("{CONTENT_KEY_NAMESPACE}|{token}|");
    {
        let mut cache = global_cache().lock_or_recover();
        cache.invalidate_where(|key| key.starts_with(&prefix));
    }
    {
        let mut set = global_inflight().lock_or_recover();
        set.retain(|key| !key.starts_with(&prefix));
    }
    {
        let mut set = global_unproducible().lock_or_recover();
        set.retain(|key| !key.starts_with(&prefix));
    }
}

/// Per-frame **level** cache lookup (DYN baseline); clones only `level`. A miss is not computed;
/// trigger `schedule_clip_pitch_jobs`.
pub fn get_clip_level_global(clip: &Clip, frame_period_ms: f64) -> Option<Vec<f32>> {
    let ck = clip_pitch_key(clip, frame_period_ms)?;
    let mut cache = global_cache().lock_or_recover();
    // Look up by content hash: clips of the same source file share one cache entry.
    cache
        .get(&ck.key)
        .filter(|cached| !cached.level.is_empty())
        .map(|cached| cached.level.clone())
}

/// Per-frame level and MIDI pitch, computed synchronously on a cache miss. For user-triggered
/// one-off tasks (syllable analysis); the render path should use `schedule_clip_pitch_jobs`.
pub fn analyze_clip_for_syllables(
    clip: &Clip,
    frame_period_ms: f64,
) -> Option<(Vec<f32>, Vec<f32>)> {
    if let (Some(level), Some(pitch)) = (
        get_clip_level_global(clip, frame_period_ms),
        get_clip_pitch_midi_global(clip, frame_period_ms),
    ) {
        return Some((level, pitch));
    }
    let analysis = analyze_clip_pitch_and_level(clip, frame_period_ms)?;
    if analysis.level.is_empty() {
        return None;
    }
    Some((analysis.level, analysis.midi))
}

/// Like [`analyze_clip_for_syllables`] but does **not** write the global render cache.
pub fn analyze_clip_for_syllables_isolated(
    clip: &Clip,
    frame_period_ms: f64,
    cancelled: &dyn Fn() -> bool,
) -> Option<(Vec<f32>, Vec<f32>)> {
    let analysis = analyze_clip_pitch_and_level_cancellable(clip, frame_period_ms, cancelled)?;
    if analysis.level.is_empty() {
        return None;
    }
    Some((analysis.level, analysis.midi))
}

/// Pitch (MIDI) cache lookup; `None` on a hit without pitch. Clones only `midi`.
pub fn get_clip_pitch_midi_global(clip: &Clip, frame_period_ms: f64) -> Option<Vec<f32>> {
    let ck = clip_pitch_key(clip, frame_period_ms)?;
    let mut cache = global_cache().lock_or_recover();
    cache
        .get(&ck.key)
        .filter(|cached| !cached.midi.is_empty())
        .map(|cached| cached.midi.clone())
}

/// Whether this key is in the cache now (diagnostic readout: `cached=` of `[pitch:f0-key]`).
pub fn clip_pitch_cache_contains(key: &str) -> bool {
    global_cache()
        .lock_or_recover()
        .contains_key(&key.to_owned())
}

/// The clip's current content cache key.
pub fn clip_pitch_cache_key(clip: &Clip, frame_period_ms: f64) -> Option<String> {
    clip_pitch_key(clip, frame_period_ms).map(|key| key.key)
}

/// Write a computed result into the global cache (clips of one source share an entry).
pub fn store_clip_pitch_cache(cached: CachedClipPitch) {
    let content_key = cached.key.clone();
    let weight = cached_pitch_bytes(&cached);
    let mut cache = global_cache().lock_or_recover();
    // Eviction is handled by `ByteBudgetCache` (true LRU + byte budget, see the cache definition).
    cache.insert(content_key.clone(), cached, weight);
    drop(cache);
    // Revoke negative memory: this content produced data now.
    global_unproducible().lock_or_recover().remove(&content_key);
}

/// Submit analysis for cache-missing clips (pitch + level from one decode); completion sends
/// `EngineCommand::ClipPitchReady`. Deduplicated via `GLOBAL_CLIP_PITCH_INFLIGHT`; selection:
/// [`clip_is_analysis_candidate`].
pub fn schedule_clip_pitch_jobs(
    tl: &TimelineState,
    engine_tx: &mpsc::Sender<crate::engine_command::EngineCommand>,
    _out_rate: u32,
) {
    // The standalone app keeps the detached-worker behavior; the plugin uses the same
    // cancellable, joinable implementation below.
    drop(schedule_clip_pitch_jobs_scoped(
        tl,
        engine_tx,
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
    ));
}

/// Host-owned worker lifetime: session cancellation does not advance the global generation.
pub fn schedule_clip_pitch_jobs_scoped(
    tl: &TimelineState,
    engine_tx: &mpsc::Sender<crate::engine_command::EngineCommand>,
    cancelled: Arc<std::sync::atomic::AtomicBool>,
) -> Vec<std::thread::JoinHandle<()>> {
    // Trace level: per-clip detail; the summary below carries the round totals.
    log::trace!(
        "[pitch_clip] schedule_clip_pitch_jobs called, clips={}",
        tl.clips.len()
    );

    // No early return when FCPE is unavailable: the DYN level does not depend on the vocoder.
    let fcpe_available = crate::fcpe_onnx::is_available();

    use crate::pitch_analysis::PitchOrigAnalysisProgressEvent;

    // Collect snapshots of the clips to compute (no slow work under the lock).
    let frame_period_ms = 5.0f64;

    // -- Phase 1: collect all clips to analyze --
    struct PendingJob {
        clip: Clip,
        ck: ClipPitchKey,
        root_track_id: String,
        inflight_key: String,
    }

    let mut pending_jobs: Vec<PendingJob> = Vec::new();
    // Per-round outcome counters (see the summary at the end).
    let mut no_source = 0usize;
    let mut not_candidate = 0usize;
    let mut cached = 0usize;
    let mut inflight = 0usize;

    for clip in &tl.clips {
        // Skip invalid clips.
        let source_path = match clip.source_path.as_deref() {
            Some(p) if !p.is_empty() => p,
            _ => {
                log::trace!("[pitch_clip] clip '{}' skipped: no source_path", clip.id);
                no_source += 1;
                continue;
            }
        };

        // Selection: [`clip_is_analysis_candidate`] (the gate side uses the same function).
        {
            if !clip_is_analysis_candidate(tl, clip, fcpe_available) {
                log::trace!(
                    "[pitch_clip] clip '{}' is not an analysis candidate (compose / dyn / render gate)",
                    clip.id
                );
                not_candidate += 1;
                continue;
            }
        }

        // Try to build the key.
        let ck = match clip_pitch_key(clip, frame_period_ms) {
            Some(k) => k,
            None => continue,
        };

        // The file check must come after the key: the gate learns "proven unproducible" through
        // the key (see the design notes page).
        if !file_exists_cached(Path::new(source_path)) {
            log::trace!(
                "[pitch_clip] clip '{}' skipped: file not found: {}",
                clip.id,
                source_path
            );
            mark_unproducible(&ck.key);
            continue;
        }

        // Skip on a cache hit (keyed by content hash; clips of one source share the cache).
        {
            let cache = global_cache().lock_or_recover();
            if cache.contains_key(&ck.key) {
                log::trace!(
                    "[pitch_clip] clip '{}' ({}) cache HIT (shared key), skipping",
                    clip.name,
                    clip.id
                );
                cached += 1;
                continue;
            }
            log::trace!(
                "[pitch_clip] clip '{}' ({}) cache MISS, will analyze",
                clip.name,
                clip.id
            );
        }

        // inflight dedup: keyed by content hash, one analysis task per source file.
        let inflight_key = ck.key.clone();
        let should_spawn = {
            let mut set = global_inflight().lock_or_recover();
            if set.contains(&inflight_key) {
                log::trace!(
                    "[pitch_clip] clip '{}' ({}) already inflight, skipping",
                    clip.name,
                    clip.id
                );
                inflight += 1;
                false
            } else {
                set.insert(inflight_key.clone());
                true
            }
        };
        if !should_spawn {
            continue;
        }

        // Always analyze the original source PCM (no stretch_cache needed); trim/rate changes
        // are applied on demand at push/assembly time.

        let root_track_id = tl.resolve_root_track_id(&clip.track_id).unwrap_or_default();
        pending_jobs.push(PendingJob {
            clip: clip.clone(),
            ck,
            root_track_id,
            inflight_key,
        });
    }

    // One summary line per round instead of per-clip lines.
    crate::pass_summary!(
        "pitch_clip",
        clips = tl.clips.len(),
        pending = pending_jobs.len(),
        cached = cached,
        inflight = inflight,
        no_source = no_source,
        not_candidate = not_candidate,
    );
    if pending_jobs.is_empty() {
        return Vec::new();
    }

    // -- Phase 2: reset the global progress state and submit analysis tasks in batch --
    let total = pending_jobs.len() as u32;
    global_batch_state().reset(total);

    // Send the analysis-start event through the kernel's process-level sink
    // (`crate::events::events()`), which handles "is a host online" itself.
    let root_track_id = pending_jobs
        .first()
        .map(|j| j.root_track_id.clone())
        .unwrap_or_default();
    debug_eprintln!(
        "[pitch_clip] emitting pitch_orig_analysis_started for root_track_id='{}'",
        root_track_id
    );
    crate::events::events().emit(
        "pitch_orig_analysis_started",
        crate::pitch_analysis::PitchOrigAnalysisStartedEvent {
            root_track_id: root_track_id.clone(),
            key: String::new(),
        },
    );
    // Send the initial progress (0%, showing the first clip name).
    let first_clip_name = pending_jobs.first().map(|j| j.clip.name.clone());
    debug_eprintln!(
        "[pitch_clip] emitting initial progress 0/{}, first_clip={:?}",
        total,
        first_clip_name
    );
    crate::events::events().emit(
        "pitch_orig_analysis_progress",
        PitchOrigAnalysisProgressEvent {
            root_track_id,
            progress: 0.0,
            current_clip_name: first_clip_name,
            completed_clips: 0,
            total_clips: total,
        },
    );

    // All jobs share one timeline snapshot (per-job clones would copy every curve).
    let tl_shared = Arc::new(tl.clone());
    let generation = current_pitch_generation();

    // A fixed-size worker pool takes jobs from a shared queue; analysis serializes on
    // fcpe_onnx::SHARED_SESSION anyway, so the pool size only bounds the memory peak.
    let worker_count = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(2)
        .clamp(1, PITCH_ANALYSIS_WORKER_CAP);
    let job_queue = Arc::new(Mutex::new(std::collections::VecDeque::from(pending_jobs)));
    let mut workers = Vec::new();
    for _ in 0..worker_count {
        let queue = Arc::clone(&job_queue);
        let tx = engine_tx.clone();
        let tl_shared = Arc::clone(&tl_shared);

        let cancelled = cancelled.clone();
        workers.push(std::thread::spawn(move || loop {
            // Lock poisoning: continue with into_inner (pop_front is atomic).
            let job = queue.lock_or_recover().pop_front();
            let Some(job) = job else { break }; // queue empty: this worker exits
            run_pitch_analysis_job(
                &job,
                &tx,
                &tl_shared,
                generation,
                total,
                frame_period_ms,
                &cancelled,
            );
        }));
    }

    /// Full lifecycle of one analysis job: analyze, push progress, release inflight, write the
    /// cache, notify the engine. Events go through the kernel's process-level sink.
    fn run_pitch_analysis_job(
        job: &PendingJob,
        tx: &mpsc::Sender<crate::engine_command::EngineCommand>,
        tl_shared: &Arc<TimelineState>,
        generation: u64,
        total: u32,
        frame_period_ms: f64,
        scope_cancelled: &std::sync::atomic::AtomicBool,
    ) {
        use crate::pitch_analysis::PitchOrigAnalysisProgressEvent;

        // Progress: starting this clip (trace level; per-clip progress is not a warning).
        log::trace!(
            "[pitch_clip] thread: starting analysis for clip '{}'",
            job.clip.name
        );
        global_batch_state().set_current(Some(job.clip.name.clone()));

        // Cancel between chunks: exit early on a project switch to free the working set.
        let cancelled = || {
            scope_cancelled.load(AtomicOrdering::Acquire)
                || current_pitch_generation() != generation
        };
        if cancelled() {
            release_inflight(&job.inflight_key);
            return;
        }
        let analysis =
            analyze_clip_pitch_and_level_cancellable(&job.clip, frame_period_ms, &cancelled);

        // The project may have switched during analysis: the result belongs to the old project,
        // so do not write the cache or advance the old batch's progress.
        if cancelled() {
            log::debug!(
                "[pitch_clip] thread: discarding result for clip '{}' (generation changed)",
                job.clip.name
            );
            release_inflight(&job.inflight_key);
            return;
        }

        // Level (or pitch) alone is worth caching.
        let has_data = analysis
            .as_ref()
            .map(|a| !a.midi.is_empty() || !a.level.is_empty())
            .unwrap_or(false);

        // One clip done: update progress.
        let completed = global_batch_state().complete_one();
        global_batch_state().set_current(None);
        // Report F0 and level separately: `has_data` alone hides "FCPE unavailable, midi empty".
        let (midi_frames, level_frames) = analysis
            .as_ref()
            .map(|a| (a.midi.len(), a.level.len()))
            .unwrap_or((0, 0));
        // Invariant: both curves share one grid (a cache write cannot be rolled back).
        debug_assert!(
            analysis
                .as_ref()
                .is_none_or(|a| a.midi.is_empty() || a.midi.len() == a.level.len()),
            "f0 and level must share one frame grid (f0={midi_frames} level={level_frames})"
        );
        log::debug!(
            "[pitch_clip] thread: clip '{}' analysis done, has_data={}, f0_frames={}, \
             level_frames={}, completed={}/{}",
            job.clip.name,
            has_data,
            midi_frames,
            level_frames,
            completed,
            total
        );

        // Send the progress event (kernel process-level event sink, as above).
        let progress = if total == 0 {
            1.0
        } else {
            completed as f32 / total as f32
        };
        crate::events::events().emit(
            "pitch_orig_analysis_progress",
            PitchOrigAnalysisProgressEvent {
                root_track_id: job.root_track_id.clone(),
                progress: progress.clamp(0.0, 1.0),
                current_clip_name: None,
                completed_clips: completed,
                total_clips: total,
            },
        );

        // Release inflight only after the cache write (else another full analysis starts), and
        // re-check the generation before writing.
        if cancelled() {
            release_inflight(&job.inflight_key);
            log::debug!(
                "[pitch_clip] thread: skipping cache store for clip '{}' (generation changed)",
                job.clip.name
            );
            return;
        }

        if let Some(analysis) = analysis.filter(|_| has_data) {
            let cached = CachedClipPitch {
                key: job.ck.key.clone(),
                midi: analysis.midi,
                level: analysis.level,
            };
            store_clip_pitch_cache(cached);
            // Others may only reschedule after the cache write (see above).
            release_inflight(&job.inflight_key);
            // Tell the engine the cache is ready (snapshot rebuild): notify every clip that
            // shares this source file, found by content hash.
            let sharing_clip_ids: Vec<String> = tl_shared
                .clips
                .iter()
                .filter_map(|c| {
                    clip_pitch_key(c, frame_period_ms)
                        .filter(|other_ck| other_ck.key == job.ck.key)
                        .map(|_| c.id.clone())
                })
                .collect();
            log::trace!(
                "[pitch_clip] thread: notifying {} clip(s) sharing content key",
                sharing_clip_ids.len()
            );
            for cid in sharing_clip_ids {
                let _ =
                    tx.send(crate::engine_command::EngineCommand::ClipPitchReady { clip_id: cid });
            }
        } else {
            // Record "no data" in negative memory so the render gate stops waiting (see the
            // design notes page).
            mark_unproducible(&job.ck.key);
            // Inflight must still be released, or "unproducible" is never retried.
            release_inflight(&job.inflight_key);
            // WARN, rate-limited (one per 10 s plus a suppression count): it happens per clip.
            crate::log_limiter::emit_limited_key(
                log::Level::Warn,
                "pitch_clip.unproducible",
                format_args!(
                    "[pitch_clip] clip '{}' produced no analysis data; the render gate will stop \
                     waiting for its original pitch line",
                    job.clip.name
                ),
            );
        }

        // After all clips finish, reset the global progress state.
        if completed >= total {
            log::debug!(
                "[pitch_clip] thread: all {} clips done, resetting batch state",
                total
            );
            global_batch_state().reset(0);
        }
    }
    workers
}

/// Analyze one clip's source audio into a **pitch curve + per-frame level** from one decode.
/// Defaults to the chunked streaming path (`crate::streaming_pitch`);
/// `HIFISHIFTER_PITCH_CHUNK_SEC=0` falls back to one-shot whole-file analysis.
pub fn analyze_clip_pitch_and_level(
    clip: &Clip,
    frame_period_ms: f64,
) -> Option<ClipPitchAnalysis> {
    analyze_clip_pitch_and_level_cancellable(clip, frame_period_ms, &|| false)
}

/// Like [`analyze_clip_pitch_and_level`], but cancellable between chunks; `None` when cancelled.
pub fn analyze_clip_pitch_and_level_cancellable(
    clip: &Clip,
    frame_period_ms: f64,
    cancelled: &dyn Fn() -> bool,
) -> Option<ClipPitchAnalysis> {
    let ck = clip_pitch_key(clip, frame_period_ms)?;
    let source_path = clip.source_path.as_deref()?;
    let want_pitch = crate::fcpe_onnx::is_available();

    let (f0_hz, level, was_cancelled) = if crate::pitch_config::PitchAnalysisConfig::global()
        .chunking_enabled
    {
        let mut source = crate::streaming_pitch::MediaFileSource::new(Path::new(source_path));
        let params = crate::streaming_pitch::StreamParams {
            analysis_rate: ck.sample_rate,
            frame_period_ms: ck.frame_period_ms,
            want_pitch,
            chunking: crate::streaming_pitch::Chunking::from_config(),
            estimator: &crate::streaming_pitch::FcpeEstimator,
            cancelled,
        };
        match crate::streaming_pitch::analyze_streaming(&mut source, &params) {
            Ok(streamed) => {
                log::debug!(
                        "[pitch_clip] streamed analysis for clip '{}': {} pitch frames, {} level frames",
                        clip.name,
                        streamed.f0_hz.len(),
                        streamed.level.len()
                    );
                (streamed.f0_hz, streamed.level, streamed.cancelled)
            }
            Err(e) => {
                // A real failure, rate-limited so one bad source does not drown other errors.
                crate::log_limiter::emit_limited_key(
                    log::Level::Error,
                    "pitch_clip.stream-analysis-failed",
                    format_args!(
                        "[pitch_clip] streaming analysis failed for clip '{}' ({}): {}",
                        clip.name, clip.id, e
                    ),
                );
                return None;
            }
        }
    } else {
        let (f0_hz, level) = analyze_whole_source(
            Path::new(source_path),
            ck.sample_rate,
            ck.frame_period_ms,
            want_pitch,
        )?;
        (f0_hz, level, false)
    };

    if was_cancelled {
        log::debug!(
            "[pitch_clip] analysis cancelled for clip '{}', discarding partial result",
            clip.name
        );
        return None;
    }

    // -- Pitch to MIDI --
    // When FCPE is unavailable only midi is empty: level is a valuable product on its own.
    let mut midi: Vec<f32> = Vec::new();
    if f0_hz.len() >= 2 {
        midi = Vec::with_capacity(f0_hz.len());
        for hz in f0_hz {
            midi.push(hz_to_midi(hz));
        }
    } else if want_pitch {
        crate::log_limiter::emit_limited_key(
            log::Level::Warn,
            "pitch_clip.few-f0-frames",
            format_args!(
                "[pitch_clip] FCPE returned too few frames for clip '{}'",
                clip.name
            ),
        );
    }

    // -- Frame grid: `midi` and `level` must be frame-aligned (the single enforcement point) --
    // The level wins: pad a short midi with 0, truncate a long one, never pad the level.
    if let Some((before, after)) = align_to_level_grid(&mut midi, level.len()) {
        log::debug!(
            "[pitch_clip] aligned the f0 grid to the level grid for clip '{}': f0={before} \
             level={after} -> {after}",
            clip.name
        );
    }

    // The cache stores the full-source curve; trim + rate resample happen on demand.

    // Small gap fill.
    let gap_ms = std::env::var("HIFISHIFTER_FCPE_F0_GAP_MS")
        .ok()
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(0.0)
        .clamp(0.0, 200.0);
    if gap_ms > 0.0 {
        let gap_frames = ((gap_ms / ck.frame_period_ms.max(0.1)).round() as isize).max(1) as usize;
        let mut last = 0.0f32;
        let mut zeros = 0usize;
        for v in midi.iter_mut() {
            if *v > 0.0 {
                last = *v;
                zeros = 0;
            } else {
                zeros += 1;
                if zeros <= gap_frames && last > 0.0 {
                    *v = last;
                }
            }
        }
    }

    Some(ClipPitchAnalysis { midi, level })
}

/// One-shot whole-file analysis: the `HIFISHIFTER_PITCH_CHUNK_SEC=0` escape valve and the
/// reference for chunked results. Memory grows linearly with material length (about 1.9 GB for
/// 1 hour of stereo), so it is off by default; add analysis logic to the chunked path instead.
fn analyze_whole_source(
    source_path: &Path,
    analysis_rate: u32,
    frame_period_ms: f64,
    want_pitch: bool,
) -> Option<(Vec<f64>, Vec<f32>)> {
    let (in_rate, in_channels, pcm) =
        crate::audio_utils::decode_audio_f32_interleaved(source_path).ok()?;
    let in_channels_usize = (in_channels as usize).max(1);
    if pcm.len() / in_channels_usize < 2 {
        return None;
    }
    // At equal rates `linear_resample_interleaved` would copy the whole decode; move it instead.
    let analysis_pcm = if in_rate == analysis_rate {
        pcm
    } else {
        let resampled = crate::mixdown::linear_resample_interleaved(
            &pcm,
            in_channels_usize,
            in_rate,
            analysis_rate,
        );
        // Release the decode buffer explicitly (it is the whole stereo PCM on long material).
        drop(pcm);
        resampled
    };
    let analysis_channels = in_channels_usize;

    let analysis_frames = analysis_pcm.len() / analysis_channels;
    if analysis_frames < 2 {
        return None;
    }

    // -- Downmix to mono (f32, not f64: FCPE takes f32; accumulation still uses f64 scalars) --
    let mut mono: Vec<f32> = Vec::with_capacity(analysis_frames);
    for f in 0..analysis_frames {
        let base = f * analysis_channels;
        let mut sum = 0.0f32;
        for c in 0..analysis_channels {
            sum += analysis_pcm[base + c];
        }
        mono.push(sum / analysis_channels as f32);
    }
    // Interleaved PCM is no longer needed.
    drop(analysis_pcm);

    // remove DC + clamp like other WORLD callers
    let mut mean = 0.0f64;
    for &v in &mono {
        mean += v as f64;
    }
    mean /= mono.len().max(1) as f64;

    let mut max_abs = 0.0f64;
    for &v in &mono {
        let a = (v as f64 - mean).abs();
        if a.is_finite() && a > max_abs {
            max_abs = a;
        }
    }
    let scale = if max_abs.is_finite() && max_abs > 1.0 {
        (1.0 / max_abs).clamp(0.0, 1.0)
    } else {
        1.0
    };

    // -- Per-frame level (DYN baseline) --
    // Use the DC-removed but **unnormalized** signal (normalization would destroy the absolute
    // meaning of DYN); compute the level first, then normalize `mono` in place.
    let level: Vec<f32> = {
        let dc_removed: Vec<f32> = mono.iter().map(|&v| (v as f64 - mean) as f32).collect();
        compute_frame_levels(&dc_removed, analysis_rate, frame_period_ms)
    };

    let mut f0_hz: Vec<f64> = Vec::new();
    if want_pitch {
        for v in mono.iter_mut() {
            *v = (((*v as f64 - mean) * scale) as f32).clamp(-1.0, 1.0);
        }
        match crate::fcpe_onnx::infer_f0_hz_f32(
            &mono,
            analysis_rate,
            frame_period_ms.max(0.1),
            crate::fcpe_onnx::FCPE_F0_MIN_HZ,
            crate::fcpe_onnx::FCPE_F0_MAX_HZ,
        ) {
            Ok(f0) => f0_hz = f0,
            Err(e) => {
                crate::log_limiter::emit_limited_key(
                    log::Level::Error,
                    "pitch_clip.fcpe-inference-failed",
                    format_args!("[pitch_clip] FCPE inference failed: {e}"),
                );
            }
        }
    }

    Some((f0_hz, level))
}

/// Compatibility wrapper: pitch curve only; None when FCPE is unavailable or inference fails.
pub fn compute_clip_pitch_midi(clip: &Clip, frame_period_ms: f64) -> Option<Vec<f32>> {
    let analysis = analyze_clip_pitch_and_level(clip, frame_period_ms)?;
    if analysis.midi.is_empty() {
        return None;
    }
    Some(analysis.midi)
}

/// Whether the root track group needs **DYN baseline** analysis: the `dyn` curve has real
/// targets, or the dynamics panel is open (see `dyn_panel_open_roots`). Deliberately ignores
/// `compose_enabled` (mix-level parameter).
pub fn dyn_needs_level_analysis(tl: &TimelineState, root_track_id: &str) -> bool {
    if let Some(entry) = tl.params_by_root_track.get(root_track_id) {
        let drawn = entry
            .extra_curves
            .get(crate::renderer::common_params::DYN_PARAM_ID)
            .map(|curve| curve.iter().any(|&v| v >= 0.0))
            .unwrap_or(false);
        if drawn {
            return true;
        }
    }
    // Read-and-release: never re-take the same lock while holding it (not reentrant).
    let panel_open = match dyn_panel_open_roots().lock() {
        Ok(roots) => roots.contains(root_track_id),
        Err(e) => e.into_inner().contains(root_track_id),
    };
    if panel_open {
        return true;
    }
    false
}

/// Root tracks whose "dynamics" panel the frontend has open (registered while open).
pub fn dyn_panel_open_roots() -> &'static std::sync::Mutex<std::collections::HashSet<String>> {
    static ROOTS: OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> = OnceLock::new();
    ROOTS.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()))
}

/// Whether this clip is **selected for analysis**: the single predicate shared by the scheduler
/// and the render gate (Compose on, DYN needed, or needed by the render gate; and data must be
/// producible). `fcpe_available` is a parameter so the "no FCPE" branch is testable.
pub fn clip_is_analysis_candidate(
    tl: &TimelineState,
    clip: &crate::state::Clip,
    fcpe_available: bool,
) -> bool {
    let root_id = tl.resolve_root_track_id(&clip.track_id).unwrap_or_default();
    let root_track = tl.tracks.iter().find(|t| t.id == root_id);
    let compose_enabled = root_track.map(|t| t.compose_enabled).unwrap_or(false);
    let dyn_needed = dyn_needs_level_analysis(tl, &root_id);
    let render_gate_open =
        crate::pitch_editing::does_clip_need_processor_render(tl, clip, clip.start_sec);
    (compose_enabled || dyn_needed || render_gate_open) && (fcpe_available || dyn_needed)
}

/// Content keys proven unable to produce an original line ("negative memory", see
/// [`clip_pitch_analysis_can_be_produced`]); written only by the scheduler/producer side.
static GLOBAL_UNPRODUCIBLE: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();

/// Entry cap of the negative memory; cleared as a whole at the cap (costs one extra wait).
const UNPRODUCIBLE_CAP: usize = 512;

fn global_unproducible() -> &'static Mutex<HashSet<String>> {
    GLOBAL_UNPRODUCIBLE.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Record "this content cannot produce an original line".
fn mark_unproducible(key: &str) {
    let mut set = global_unproducible().lock_or_recover();
    if set.len() >= UNPRODUCIBLE_CAP {
        set.clear();
    }
    set.insert(key.to_owned());
}

/// Whether this content is already proven unable to produce an original line.
fn is_unproducible(key: &str) -> bool {
    global_unproducible().lock_or_recover().contains(key)
}

/// Whether this clip's original line **can still be produced** (waiting can still yield a
/// result). [`clip_is_analysis_candidate`] is static; this also subtracts keys that cannot be
/// built and content proven unproducible ([`global_unproducible`]); the gate then lets
/// rendering pass (fallback: [`crate::pitch_editing::PitchCurvesSnapshot::midi_at_time`]).
pub fn clip_pitch_analysis_can_be_produced(
    tl: &TimelineState,
    clip: &crate::state::Clip,
    frame_period_ms: f64,
) -> bool {
    if !clip_is_analysis_candidate(tl, clip, crate::fcpe_onnx::is_available()) {
        return false;
    }
    // No key (missing identity / non-positive length): the scheduler skips, so claim nothing.
    let Some(ck) = clip_pitch_key(clip, frame_period_ms) else {
        return false;
    };
    !is_unproducible(&ck.key)
}

/// Map a per-frame analysis curve (level or pitch) from the full source domain to the clip's
/// visible interval; delegates to `trim_and_resample_midi` (single implementation).
pub fn trim_and_resample_curve(
    full_curve: &[f32],
    frame_period_ms: f64,
    source_start_sec: f64,
    source_end_sec: f64,
    playback_rate: f64,
    clip_timeline_len_sec: f64,
    loop_enabled: bool,
    media_total_sec: Option<f64>,
    reversed: bool,
) -> Vec<f32> {
    trim_and_resample_midi(
        full_curve,
        frame_period_ms,
        source_start_sec,
        source_end_sec,
        playback_rate,
        clip_timeline_len_sec,
        loop_enabled,
        media_total_sec,
        reversed,
    )
}

/// Trim the source range from the full MIDI curve and resample by playback_rate; returns the
/// curve of the clip's visible interval.
///
/// - `full_midi`: full-source MIDI curve (FCPE output, `frame_period_ms` apart);
/// - `playback_rate`: >1 faster, <1 slower;
/// - `clip_timeline_len_sec`: visible clip length on the timeline;
/// - `media_total_sec`: total media duration (Loop wrap period D); None for non-Loop or unknown;
/// - `reversed`: Loop walks down from `source_end` and wraps; non-Loop uses an ascending
///   window, so pass the redirected window `[se-len*r, se]` (`clip_pitch_trim_window_sec`) and
///   flip the output afterwards.
pub fn trim_and_resample_midi(
    full_midi: &[f32],
    frame_period_ms: f64,
    source_start_sec: f64,
    source_end_sec: f64,
    playback_rate: f64,
    clip_timeline_len_sec: f64,
    loop_enabled: bool,
    media_total_sec: Option<f64>,
    reversed: bool,
) -> Vec<f32> {
    let fp = frame_period_ms.max(0.1);
    let src_start = source_start_sec.max(0.0);

    // Sanitize the rate: non-finite / too small counts as 1.0.
    let rate = if playback_rate.is_finite() && playback_rate > 1e-6 {
        playback_rate
    } else {
        1.0
    };

    // Derived window (non-Loop forward): end = start + timeline length x rate, as in audio
    // rendering; a stale stored source_end must not freeze the window. Use the raw source_start
    // (may be negative); Loop / reverse keep the caller's anchor fields.
    let source_end_sec = if !loop_enabled && !reversed {
        source_start_sec + clip_timeline_len_sec.max(0.0) * rate
    } else {
        source_end_sec
    };

    // Cut the source range from the full curve.
    let src_start_frame = ((src_start * 1000.0) / fp).round().max(0.0) as usize;

    // Target frame count on the timeline (output length), needed to align the slice end.
    let target_frames = ((clip_timeline_len_sec * 1000.0) / fp).round().max(1.0) as usize;

    // Slice end: at rate about 1 it must be exactly target_frames frames (round(source_end/fp)
    // can be off by one and would scale the whole curve, drifting against pv.orig).
    let src_end_frame = if !loop_enabled && (rate - 1.0).abs() <= 1e-6 {
        src_start_frame.saturating_add(target_frames)
    } else {
        ((source_end_sec * 1000.0) / fp).round().max(0.0) as usize
    };
    let src_end_frame = src_end_frame.min(full_midi.len());

    // -- Loop: wrap modulo the whole media file --
    // idx(i) = floor_mod(anchor +/- round(i*rate), N); forward anchor = raw source_start, reverse
    // anchor = min(source_end, D). Must run before the empty-window check: a Loop split creates a
    // wrap-around window (start > end).
    if loop_enabled {
        if let Some(total_sec) = media_total_sec.filter(|v| v.is_finite() && *v > 0.0) {
            if full_midi.is_empty() {
                return Vec::new();
            }
            let n = (((total_sec * 1000.0) / fp).round() as usize)
                .min(full_midi.len())
                .max(1);
            let anchor_f = ((source_start_sec * 1000.0) / fp).round() as i64;
            // Reverse anchor as in audio: min(source_end, D), no max(0); negatives wrap.
            let anchor_r = ((source_end_sec.min(total_sec)) * 1000.0 / fp).round() as i64;
            let target_frames = ((clip_timeline_len_sec * 1000.0) / fp).round().max(1.0) as usize;
            let mut out = Vec::with_capacity(target_frames);
            for i in 0..target_frames {
                let consumed = (i as f64 * rate).round() as i64;
                let idx_i = if reversed {
                    anchor_r - 1 - consumed
                } else {
                    anchor_f + consumed
                };
                let idx = idx_i.rem_euclid(n as i64) as usize;
                out.push(full_midi[idx]);
            }
            return out;
        }
    }

    // Loop + unknown media duration + wrap-around window: the empty check below would clear the
    // curve; fall back to "the whole cached curve is the wrap period".
    if loop_enabled && src_start_frame >= src_end_frame {
        if full_midi.is_empty() {
            return Vec::new();
        }
        let n = full_midi.len();
        let anchor_f = ((source_start_sec * 1000.0) / fp).round() as i64;
        let anchor_r = src_end_frame as i64;
        let target_frames = ((clip_timeline_len_sec * 1000.0) / fp).round().max(1.0) as usize;
        let mut out = Vec::with_capacity(target_frames);
        for i in 0..target_frames {
            let consumed = (i as f64 * rate).round() as i64;
            let idx_i = if reversed {
                anchor_r - 1 - consumed
            } else {
                anchor_f + consumed
            };
            let idx = idx_i.rem_euclid(n as i64) as usize;
            out.push(full_midi[idx]);
        }
        return out;
    }

    // Non-Loop: a window leaving the media domain uses the window mapping with silence (output
    // frame i = source coordinate win_start + (i - lead)*rate, silent outside); windows fully
    // inside keep the "trim + linear resample" path.
    if !loop_enabled {
        let raw_end_frame_i64 = ((source_end_sec * 1000.0) / fp).round() as i64;
        let window_crosses_media = source_start_sec < 0.0
            || source_end_sec < 0.0
            || raw_end_frame_i64 > full_midi.len() as i64;
        if window_crosses_media {
            let target_frames = ((clip_timeline_len_sec.max(0.0) * 1000.0) / fp)
                .round()
                .max(1.0) as usize;
            return assemble_nonloop_pitch_from_window(
                full_midi,
                fp,
                source_start_sec,
                source_end_sec,
                rate,
                target_frames,
            );
        }
    }

    if src_start_frame >= src_end_frame {
        // Rate-limited: this per-clip log repeats often and usually describes a correct state.
        crate::log_limiter::emit_limited_key(
            log::Level::Debug,
            "pitch.trim.empty",
            format_args!(
                "[pitch:trim] EMPTY: src_start={:.3}s src_end={:.3}s full_midi_len={}                  start_frame={} end_frame={} → empty",
                source_start_sec,
                source_end_sec,
                full_midi.len(),
                src_start_frame,
                src_end_frame,
            ),
        );
        return Vec::new();
    }

    let trimmed = &full_midi[src_start_frame..src_end_frame];

    // Resample by 1/playback_rate to the clip timeline length (target_frames computed above).

    // Unknown media duration: degrade to window wrapping; reverse walks down from the window end.
    if loop_enabled && target_frames > trimmed.len() {
        let window_frames = trimmed.len();
        let mut out = Vec::with_capacity(target_frames);
        for i in 0..target_frames {
            let u = i as f64 * rate;
            let wrapped = (u % (window_frames as f64)).round() as usize;
            let idx = if reversed {
                (src_end_frame - 1).saturating_sub(wrapped.min(window_frames - 1))
            } else {
                src_start_frame + wrapped.min(window_frames - 1)
            };
            out.push(full_midi[idx]);
        }
        return out;
    }

    // Defensive clamp: at rate about 1.0 target_frames must not exceed the trimmed length.
    let rate_near_one = (playback_rate - 1.0).abs() <= 0.01;
    let target_frames = if !loop_enabled
        && rate_near_one
        && target_frames > trimmed.len()
        && !trimmed.is_empty()
    {
        crate::log_limiter::emit_limited_key(
                log::Level::Debug,
                "pitch.trim.clamp",
                format_args!(
                    "[pitch:trim] CLAMP: target_frames {} > trimmed {} (rate≈1), clamping to trimmed.len()",
                    target_frames,
                    trimmed.len(),
                ),
            );
        trimmed.len()
    } else {
        target_frames
    };

    // Validate the time-stretch ratio: `trimmed.len() / target_frames` must equal `rate`.
    if !loop_enabled && !trimmed.is_empty() {
        let expected = target_frames as f64 * rate;
        let delta = trimmed.len() as f64 - expected;
        if delta.abs() > 1.0 {
            crate::log_limiter::emit_limited_key(
                log::Level::Debug,
                "pitch.trim.mismatch",
                format_args!(
                    "[pitch:trim] MISMATCH: trimmed={} target_frames={} rate={:.6}                      expected_trimmed={:.1} delta={:.1} (窗口帧数与时间伸缩比对不上)",
                    trimmed.len(),
                    target_frames,
                    rate,
                    expected,
                    delta,
                ),
            );
        }
    }
    // Hot-path tracing probe, not an anomaly (the CLAMP / MISMATCH above are the warnings).
    log::trace!(
        "[pitch:trim] src_start={:.3}s src_end={:.3}s rate={:.2} tl_len={:.3}s \
         full_midi_len={} trimmed=[{}..{}]={} → target_frames={}",
        source_start_sec,
        source_end_sec,
        playback_rate,
        clip_timeline_len_sec,
        full_midi.len(),
        src_start_frame,
        src_end_frame,
        trimmed.len(),
        target_frames,
    );

    resample_curve_linear(trimmed, target_frames)
}

/// Non-Loop **consumption window to clip timeline frame curve** (with silence): output frame
/// `i` maps to source coordinate `win_start_sec + i*rate`; coordinates outside the media output 0.
/// Length is always `target_frames`. Reverse: call with the redirected window `[se-len*r, se]`,
/// then flip the output.
pub fn assemble_nonloop_pitch_from_window(
    full_midi: &[f32],
    fp: f64,
    win_start_sec: f64,
    win_end_sec: f64,
    rate: f64,
    target_frames: usize,
) -> Vec<f32> {
    let mut out = vec![0.0f32; target_frames];
    if target_frames == 0 {
        return out;
    }
    let win_start_frame_f = (win_start_sec * 1000.0) / fp;
    // Clamp to the curve length too: the window end may pass the cache end (a certain panic
    // otherwise). The upper bound is the **unrounded** window end, or the last legal sample is
    // zeroed. See the design notes page.
    let win_end_limit = ((win_end_sec * 1000.0) / fp).min(full_midi.len() as f64);
    for (i, slot) in out.iter_mut().enumerate() {
        let src_f = win_start_frame_f + i as f64 * rate;
        let idx = src_f.round() as i64;
        if idx < 0 || (idx as f64) >= win_end_limit {
            continue; // outside the media domain: silence
        }
        *slot = full_midi[idx as usize];
    }
    out
}

/// Invalidate the pitch cache of a clip (affects every clip sharing the source).
pub fn invalidate_clip_pitch_cache(clip: &Clip) {
    let Some(ck) = clip_pitch_key(clip, 5.0) else {
        return;
    };
    let mut cache = global_cache().lock_or_recover();
    cache.pop(&ck.key);
}

/// Clear the inflight mark of the clip's source file (after handle_stretch_ready).
pub fn clear_clip_inflight(clip: &Clip) {
    let Some(ck) = clip_pitch_key(clip, 5.0) else {
        return;
    };
    let mut set = global_inflight().lock_or_recover();
    set.remove(&ck.key);
}

pub fn get_clips_for_root<'a>(tl: &'a TimelineState, root_track_id: &str) -> Vec<&'a Clip> {
    let mut out: Vec<&'a Clip> = tl
        .clips
        .iter()
        .filter(|c| tl.resolve_root_track_id(&c.track_id).as_deref() == Some(root_track_id))
        .collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// Warm the content cache on an isolated draft, without live timeline locks.
///
/// The MCP query path works on a cloned draft: this is the synchronous
/// cache-to-root step that lets a following `get_param_frames` see the
/// published `pitch_orig` without waiting for the engine worker.
pub fn prepare_draft_pitch(tl: &mut TimelineState, root: &str) -> bool {
    let fp = tl.frame_period_ms();
    let key = crate::pitch_analysis::build_root_pitch_key(tl, root);
    let layout = crate::pitch_analysis::build_root_pitch_layout_key(tl, root);
    if tl.params_by_root_track.get(root).is_some_and(|p| {
        p.pitch_orig_key.as_deref() == Some(key.as_str())
            && p.pitch_layout_key.as_deref() == Some(layout.as_str())
    }) {
        return true;
    }
    let generation = current_pitch_generation();
    for clip in crate::pitch_analysis::pitch_source_projection(tl, root) {
        let Some(ck) = clip_pitch_cache_key(clip, fp) else {
            continue;
        };
        if global_cache()
            .lock_or_recover()
            .get(&ck)
            .is_some_and(|v| !v.midi.is_empty())
        {
            continue;
        }
        let Some(a) = analyze_clip_pitch_and_level_cancellable(clip, fp, &|| {
            current_pitch_generation() != generation
        }) else {
            continue;
        };
        if generation != current_pitch_generation() {
            return false;
        }
        if !a.midi.is_empty() {
            store_clip_pitch_cache(CachedClipPitch {
                key: ck,
                midi: a.midi,
                level: a.level,
            });
        }
    }
    let Some(assembly) = crate::editor::pitch_ledger::assemble(tl, root) else {
        return false;
    };
    if !assembly.all_cache_hit {
        return false;
    }
    tl.ensure_params_for_root(root);
    if let Some(p) = tl.params_by_root_track.get_mut(root) {
        crate::editor::pitch_ledger::apply_assembled_pitch(p, &assembly.baseline);
        p.has_pitch_adjustment_active = assembly.has_pitch_adjustment;
    }
    true
}

#[cfg(test)]
mod tests;
