//! Clip pitch result cache: content key, byte-budget LRU, inflight set and negative memory.
//!
//! Design notes: docs/backend/hifishifter-kernel/pitch_analysis/cache.md

use super::quantize_u32;
use crate::byte_budget_cache::ByteBudgetCache;
use crate::state::Clip;
use crate::sync::MutexExt;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

#[derive(Debug, Clone)]
pub(super) struct ClipPitchKey {
    pub(super) key: String,
    pub(super) frame_period_ms: f64,
    pub(super) sample_rate: u32,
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
/// Stand-in capacity for `env_config::clip_pitch_cache_max_entries() == Some(0)` ("unlimited");
/// the byte budget is the real bound.
const UNBOUNDED_ENTRY_CAPACITY: usize = 1 << 20;

fn clip_pitch_cache_max_entries() -> usize {
    *CLIP_PITCH_CACHE_MAX_ENTRIES.get_or_init(|| {
        match crate::env_config::clip_pitch_cache_max_entries() {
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
        match crate::env_config::pitch_cache_budget_mb() {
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

pub(super) fn global_inflight() -> &'static Mutex<HashSet<String>> {
    GLOBAL_CLIP_PITCH_INFLIGHT.get_or_init(|| Mutex::new(HashSet::new()))
}

pub(super) fn release_inflight(key: &str) {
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

// -- file_sig cache (10 s TTL, avoids filesystem I/O on every UpdateTimeline) --

pub(super) struct FileSigEntry {
    sig: (u64, u64),
    fetched_at: Instant,
}

static GLOBAL_FILE_SIG_CACHE: OnceLock<Mutex<HashMap<PathBuf, FileSigEntry>>> = OnceLock::new();

pub(super) fn global_file_sig_cache() -> &'static Mutex<HashMap<PathBuf, FileSigEntry>> {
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
pub(super) fn file_exists_cached(path: &Path) -> bool {
    let (len, _) = file_sig(path);
    len > 0
}

/// Whether the clip's media reference is a **really readable file** (in the render view
/// `source_path` may be an ARA `persistentID`, not a path). Shares the scheduler's 10 s cache.
pub fn source_path_is_readable(path: &str) -> bool {
    !path.is_empty() && file_exists_cached(Path::new(path))
}

/// The **content key** of this clip, computed from one identity ([`ClipContentIdentity`]), never
/// from view-dependent clip fields. A zero-length clip returns `None` (nothing to analyze).
pub(super) fn clip_pitch_key(clip: &Clip, frame_period_ms: f64) -> Option<ClipPitchKey> {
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

/// Content keys proven unable to produce an original line ("negative memory", see
/// `clip_jobs::clip_pitch_analysis_can_be_produced`); written only by the scheduler/producer side.
static GLOBAL_UNPRODUCIBLE: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();

/// Entry cap of the negative memory; cleared as a whole at the cap (costs one extra wait).
const UNPRODUCIBLE_CAP: usize = 512;

pub(super) fn global_unproducible() -> &'static Mutex<HashSet<String>> {
    GLOBAL_UNPRODUCIBLE.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Record "this content cannot produce an original line".
pub(super) fn mark_unproducible(key: &str) {
    let mut set = global_unproducible().lock_or_recover();
    if set.len() >= UNPRODUCIBLE_CAP {
        set.clear();
    }
    set.insert(key.to_owned());
}

/// Whether this content is already proven unable to produce an original line.
pub(super) fn is_unproducible(key: &str) -> bool {
    global_unproducible().lock_or_recover().contains(key)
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

#[cfg(test)]
mod tests;
