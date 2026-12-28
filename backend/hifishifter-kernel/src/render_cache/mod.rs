//! Render cache persistence: whole-clip render results stored on disk keyed by content hash.
//!
//! Design notes: docs/backend/hifishifter-kernel/render_cache/mod.md

pub mod format;
mod store;
mod writer;

use crate::sync::{MutexExt, RwLockExt};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::Duration;

use format::EntryKind;
use store::Store;

use crate::synth_clip_cache::{
    BreathNoiseCacheEntry, BreathNoiseCacheKey, RenderedClipCacheEntry, RenderedClipCacheKey,
};

/// Cache write mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteMode {
    /// Write asynchronously as soon as rendering finishes (default, most robust).
    Immediate,
    /// Write in a batch at app exit (saves I/O; a crash loses unwritten entries).
    OnExit,
    /// Write only when the project is saved (fallback for the most I/O-sensitive users).
    Manual,
}

impl WriteMode {
    fn from_setting(value: &str) -> Self {
        match value {
            "onExit" => Self::OnExit,
            "manual" => Self::Manual,
            _ => Self::Immediate,
        }
    }
}

/// Immutable snapshot of the runtime settings (passed across threads).
#[derive(Debug, Clone)]
pub struct RuntimeSettingsSnapshot {
    pub enabled: bool,
    pub max_size_bytes: u64,
    pub max_age_secs: u64,
    pub min_clip_secs: f64,
    pub min_entry_bytes: u64,
    pub max_entry_bytes: u64,
    pub write_mode: WriteMode,
    pub verify_checksum: bool,
    pub min_free_disk_bytes: u64,
    /// Whether audio export reuses the render cache (management panel setting; default on).
    pub export_reuse_enabled: bool,
    /// Effective cache root (custom / system already resolved).
    pub base_dir: PathBuf,
}

#[derive(Debug, Clone)]
struct Runtime {
    snapshot: RuntimeSettingsSnapshot,
    /// System cache root (injected at startup).
    system_dir: PathBuf,
}

/// Conservative default (before init / before settings are applied): on, no cap, system temp dir.
fn default_runtime() -> Runtime {
    let system_dir = std::env::temp_dir()
        .join("hifishifter")
        .join("render_cache");
    Runtime {
        snapshot: RuntimeSettingsSnapshot {
            enabled: true,
            max_size_bytes: 0,
            max_age_secs: 0,
            min_clip_secs: 0.0,
            min_entry_bytes: 4 * 1024,
            max_entry_bytes: 512 * 1024 * 1024,
            write_mode: WriteMode::Immediate,
            verify_checksum: true,
            export_reuse_enabled: true,
            min_free_disk_bytes: 0,
            base_dir: system_dir.clone(),
        },
        system_dir,
    }
}

static RUNTIME: OnceLock<RwLock<Runtime>> = OnceLock::new();

fn runtime() -> &'static RwLock<Runtime> {
    RUNTIME.get_or_init(|| RwLock::new(default_runtime()))
}

static SESSION_HITS: AtomicU64 = AtomicU64::new(0);
static SESSION_MISSES: AtomicU64 = AtomicU64::new(0);
static SESSION_STORED: AtomicU64 = AtomicU64::new(0);
static SESSION_WRITE_ERRORS: AtomicU64 = AtomicU64::new(0);
static PRUNED_ONCE: AtomicBool = AtomicBool::new(false);
static CURRENT_PROJECT_ID: AtomicU64 = AtomicU64::new(0);

fn note_stored() {
    SESSION_STORED.fetch_add(1, Ordering::Relaxed);
}

fn note_write_error() {
    SESSION_WRITE_ERRORS.fetch_add(1, Ordering::Relaxed);
}

fn note_hit() {
    SESSION_HITS.fetch_add(1, Ordering::Relaxed);
}

fn note_miss() {
    SESSION_MISSES.fetch_add(1, Ordering::Relaxed);
}

/// Why a render product was rejected for persistence (see the design notes page).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    /// The persistent cache master switch is off.
    Disabled,
    /// Empty product (0 frames / 0 sample rate).
    Empty,
    /// Shorter than the user's duration floor.
    TooShort,
    /// Smaller than the per-entry size floor.
    TooSmall,
    /// Larger than the per-entry size cap.
    TooLarge,
    /// Free disk space is below the reserved amount.
    LowDiskSpace,
    /// Product contains non-finite samples (NaN / ±Inf); a hard gate, see the design notes page.
    NonFinite,
}

impl SkipReason {
    /// All reasons in a fixed order (stable statistics output for comparison and tests).
    pub const ALL: [SkipReason; 7] = [
        SkipReason::Disabled,
        SkipReason::Empty,
        SkipReason::TooShort,
        SkipReason::TooSmall,
        SkipReason::TooLarge,
        SkipReason::LowDiskSpace,
        SkipReason::NonFinite,
    ];

    /// Stable identifier (log / JSON key; do not change with wording).
    pub fn id(self) -> &'static str {
        match self {
            SkipReason::Disabled => "disabled",
            SkipReason::Empty => "empty",
            SkipReason::TooShort => "tooShort",
            SkipReason::TooSmall => "tooSmall",
            SkipReason::TooLarge => "tooLarge",
            SkipReason::LowDiskSpace => "lowDiskSpace",
            SkipReason::NonFinite => "nonFinite",
        }
    }

    /// Index into [`AdmissionCounters::skipped_by_reason`].
    pub fn index(self) -> usize {
        match self {
            SkipReason::Disabled => 0,
            SkipReason::Empty => 1,
            SkipReason::TooShort => 2,
            SkipReason::TooSmall => 3,
            SkipReason::TooLarge => 4,
            SkipReason::LowDiskSpace => 5,
            SkipReason::NonFinite => 6,
        }
    }
}

/// Session-level admission counter snapshot.
///
/// Counters only grow; callers take before/after deltas per round, because background rendering
/// restarts repeatedly and the global total would pollute per-round results.
#[derive(Debug, Clone, Copy, Default)]
pub struct AdmissionCounters {
    /// Entries that passed admission and were handed to the writer (not necessarily on disk; see
    /// `session_stored`).
    pub accepted: u64,
    pub skipped: u64,
    /// Rejection counts in [`SkipReason::ALL`] order.
    pub skipped_by_reason: [u64; SkipReason::ALL.len()],
}

impl AdmissionCounters {
    /// Difference of two snapshots (`self` is the earlier one).
    pub fn since(&self, earlier: &AdmissionCounters) -> AdmissionCounters {
        let mut skipped_by_reason = [0u64; SkipReason::ALL.len()];
        for (slot, (now, before)) in skipped_by_reason.iter_mut().zip(
            self.skipped_by_reason
                .iter()
                .zip(earlier.skipped_by_reason.iter()),
        ) {
            *slot = now.saturating_sub(*before);
        }
        AdmissionCounters {
            accepted: self.accepted.saturating_sub(earlier.accepted),
            skipped: self.skipped.saturating_sub(earlier.skipped),
            skipped_by_reason,
        }
    }

    /// Reason breakdown like `tooShort=175` (non-zero items only; empty when all zero).
    pub fn reason_summary(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        for reason in SkipReason::ALL {
            let count = self.skipped_by_reason[reason.index()];
            if count > 0 {
                parts.push(format!("{}={}", reason.id(), count));
            }
        }
        parts.join(" ")
    }
}

static SESSION_ACCEPTED: AtomicU64 = AtomicU64::new(0);
// The array length is pinned to SkipReason::ALL.len(): a missing initializer fails to compile
// instead of panicking out of bounds in `note_skipped`.
static SESSION_SKIPPED: [AtomicU64; SkipReason::ALL.len()] = [
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
];

fn note_accepted() {
    SESSION_ACCEPTED.fetch_add(1, Ordering::Relaxed);
}

/// Finiteness invariant of the disk cache: no payload may contain non-finite samples (NaN /
/// ±Inf). A pure function so it can be unit-tested without touching global state.
fn payload_is_finite(bufs: &[&[f32]]) -> bool {
    bufs.iter().all(|buf| buf.iter().all(|v| v.is_finite()))
}

fn note_skipped(reason: SkipReason) {
    SESSION_SKIPPED[reason.index()].fetch_add(1, Ordering::Relaxed);
}

/// Session-level admission counters (per-pass deltas and the statistics panel).
pub fn admission_counters() -> AdmissionCounters {
    let mut skipped_by_reason = [0u64; SkipReason::ALL.len()];
    let mut skipped = 0u64;
    for (slot, counter) in skipped_by_reason.iter_mut().zip(SESSION_SKIPPED.iter()) {
        let value = counter.load(Ordering::Relaxed);
        *slot = value;
        skipped = skipped.saturating_add(value);
    }
    AdmissionCounters {
        accepted: SESSION_ACCEPTED.load(Ordering::Relaxed),
        skipped,
        skipped_by_reason,
    }
}

/// Entries successfully written (accumulated asynchronously by the writer thread, so it lags
/// `accepted` of [`admission_counters`]).
pub fn session_stored() -> u64 {
    SESSION_STORED.load(Ordering::Relaxed)
}

/// Injects the system cache root (called at `lib.rs` startup; falls back to a temp dir if not).
pub fn init(system_dir: PathBuf) {
    let mut rt = runtime().write_or_recover();
    rt.system_dir = system_dir.clone();
    if rt.snapshot.base_dir != system_dir {
        // Follow the system directory only if the user has not customised it (still the default).
        let is_default = rt.snapshot.base_dir == default_runtime().system_dir;
        if is_default {
            rt.snapshot.base_dir = system_dir;
        }
    }
}

/// Applies UI settings (called from `get_ui_settings` / `save_ui_settings`).
pub fn apply_settings(settings: &crate::config::RenderCacheSettings) {
    let normalized = settings.normalized();
    let (dir_changed, max_age_secs) = {
        let mut rt = runtime().write_or_recover();
        let resolved = match normalized.location.as_str() {
            "custom" => normalized
                .custom_dir
                .as_ref()
                .map(PathBuf::from)
                .filter(|dir| ensure_writable(dir))
                .unwrap_or_else(|| rt.system_dir.clone()),
            _ => rt.system_dir.clone(),
        };
        let dir_changed = resolved != rt.snapshot.base_dir;
        rt.snapshot = RuntimeSettingsSnapshot {
            enabled: normalized.enabled,
            max_size_bytes: normalized.max_size_bytes(),
            max_age_secs: normalized.max_age_secs(),
            min_clip_secs: normalized.min_clip_secs,
            min_entry_bytes: normalized.min_entry_bytes(),
            max_entry_bytes: normalized.max_entry_bytes(),
            write_mode: WriteMode::from_setting(&normalized.write_mode),
            verify_checksum: normalized.verify_checksum,
            export_reuse_enabled: normalized.export_reuse_enabled,
            min_free_disk_bytes: normalized.min_free_disk_bytes(),
            base_dir: resolved,
        };
        (dir_changed, rt.snapshot.max_age_secs)
    };

    if dir_changed {
        let _ = Store::new(current_dir()).ensure_dirs();
    }
    // Run one age-based cleanup on the first settings application after startup (async).
    if !PRUNED_ONCE.swap(true, Ordering::AcqRel) {
        writer::enqueue_prune(max_age_secs);
    }
    if normalized.enabled {
        writer::enqueue_evict();
    }
}

/// Whether the persistent cache is enabled.
pub fn enabled() -> bool {
    runtime_snapshot().enabled
}

/// Whether audio export reuses the render cache.
///
/// Separate from the master switch [`enabled`]: this only controls whether **export** reads and
/// writes the cache; with it off, export renders itself while preview/playback still use it.
pub fn export_reuse_enabled() -> bool {
    runtime_snapshot().export_reuse_enabled
}

/// Effective cache root.
pub fn current_dir() -> PathBuf {
    runtime_snapshot().base_dir
}

/// Current runtime snapshot.
pub fn runtime_snapshot() -> RuntimeSettingsSnapshot {
    runtime().read_or_recover().snapshot.clone()
}

/// Records the current project identity (on open/new/save-as), used by "clear current project".
pub fn set_current_project_id(id: u64) {
    CURRENT_PROJECT_ID.store(id, Ordering::Relaxed);
}

pub fn current_project_id() -> u64 {
    CURRENT_PROJECT_ID.load(Ordering::Relaxed)
}

/// Derives the project identity hash from the project path (0 = unknown).
///
/// Uses a normalised lowercase path with unified separators, so spelling variants hit the same
/// identity. A moved or renamed project counts as new (acceptable: only extra capacity is used).
pub fn project_id_for_path(path: Option<&str>) -> u64 {
    let Some(path) = path else {
        return 0;
    };
    let normalized: String = path
        .trim()
        .replace('\\', "/")
        .to_lowercase()
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect::<Vec<_>>()
        .join("/");
    if normalized.is_empty() {
        return 0;
    }
    // FNV-1a 64; the top bit is set to avoid the "0 = unknown" value.
    let mut h: u64 = 14695981039346656037;
    for b in normalized.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(1099511628211);
    }
    h | 1
}

/// Reads a whole-clip render entry.
pub fn load_rendered(
    key: &RenderedClipCacheKey,
    expected_sample_rate: u32,
) -> Option<RenderedClipCacheEntry> {
    let rt = runtime_snapshot();
    if !rt.enabled {
        return None;
    }
    let loaded = Store::new(rt.base_dir.clone()).load(
        EntryKind::Rendered,
        key.param_hash,
        expected_sample_rate,
        rt.verify_checksum,
    );
    let Some(loaded) = loaded else {
        note_miss();
        return None;
    };
    let expected_frames = loaded.header.frames as usize * 2;
    if loaded.primary.len() != expected_frames {
        note_miss();
        return None;
    }
    note_hit();
    Some(RenderedClipCacheEntry {
        pcm_stereo: Arc::new(loaded.primary),
        breath_noise_stereo: loaded.secondary.map(Arc::new),
        frames: loaded.header.frames as u64,
        sample_rate: loaded.header.sample_rate,
        rendered_take_id: loaded.header.take_id,
    })
}

/// Whether a whole-clip entry exists on disk for the key (existence only, payload not read).
///
/// For miss-attribution diagnostics only. The hit path must use [`load_rendered`], which verifies
/// header, sample rate, pipeline fingerprint and checksum; "file exists" never means "usable".
pub fn contains_rendered(hash: u64) -> bool {
    let rt = runtime_snapshot();
    if !rt.enabled {
        return false;
    }
    Store::new(rt.base_dir.clone())
        .path_for(EntryKind::Rendered, hash)
        .is_file()
}

/// Reads the standalone breath-noise stem.
pub fn load_noise(
    key: &BreathNoiseCacheKey,
    expected_sample_rate: u32,
) -> Option<BreathNoiseCacheEntry> {
    let rt = runtime_snapshot();
    if !rt.enabled {
        return None;
    }
    let loaded = Store::new(rt.base_dir.clone()).load(
        EntryKind::Noise,
        key.param_hash,
        expected_sample_rate,
        rt.verify_checksum,
    );
    let Some(loaded) = loaded else {
        note_miss();
        return None;
    };
    if loaded.primary.len() != loaded.header.frames as usize * 2 {
        note_miss();
        return None;
    }
    note_hit();
    Some(BreathNoiseCacheEntry {
        noise_stereo: Arc::new(loaded.primary),
        frames: loaded.header.frames as u64,
        sample_rate: loaded.header.sample_rate,
    })
}

/// Queues a whole-clip render entry.
pub fn store_rendered(key: &RenderedClipCacheKey, entry: &RenderedClipCacheEntry) {
    let payload_bytes = entry.pcm_stereo.len() as u64 * 4
        + entry
            .breath_noise_stereo
            .as_ref()
            .map(|n| n.len() as u64 * 4)
            .unwrap_or(0);
    let rt = runtime_snapshot();
    if let Err(reason) = admit(&rt, entry.frames, entry.sample_rate, payload_bytes) {
        note_skipped(reason);
        return;
    }
    // The finiteness scan runs after the permission checks (no wasted scan when the cache is off
    // or the entry too large). This is the only disk-cache entry (`store_*`): block non-finite
    // products here.
    let secondary_finite = entry
        .breath_noise_stereo
        .as_ref()
        .is_none_or(|n| payload_is_finite(&[n]));
    if !payload_is_finite(&[&entry.pcm_stereo]) || !secondary_finite {
        note_skipped(SkipReason::NonFinite);
        return;
    }
    note_accepted();
    dispatch(
        writer::PendingEntry {
            kind: EntryKind::Rendered,
            hash: key.param_hash,
            sample_rate: entry.sample_rate,
            project_id: current_project_id(),
            take_id: entry.rendered_take_id.clone(),
            primary: entry.pcm_stereo.clone(),
            secondary: entry.breath_noise_stereo.clone(),
            bytes: payload_bytes,
        },
        &rt,
    );
}

/// Queues the standalone breath-noise stem.
pub fn store_noise(key: &BreathNoiseCacheKey, entry: &BreathNoiseCacheEntry) {
    let payload_bytes = entry.noise_stereo.len() as u64 * 4;
    let rt = runtime_snapshot();
    if let Err(reason) = admit(&rt, entry.frames, entry.sample_rate, payload_bytes) {
        note_skipped(reason);
        return;
    }
    // Same disk invariant as store_rendered (see SkipReason::NonFinite).
    if !payload_is_finite(&[&entry.noise_stereo]) {
        note_skipped(SkipReason::NonFinite);
        return;
    }
    note_accepted();
    dispatch(
        writer::PendingEntry {
            kind: EntryKind::Noise,
            hash: key.param_hash,
            sample_rate: entry.sample_rate,
            project_id: current_project_id(),
            take_id: None,
            primary: entry.noise_stereo.clone(),
            secondary: None,
            bytes: payload_bytes,
        },
        &rt,
    );
}

/// Persistence admission decision (pure function, testable).
///
/// Criteria in order: master switch, empty product, size floor
/// ([`RuntimeSettingsSnapshot::min_entry_bytes`], the main criterion, 4 KB by default), duration
/// floor ([`RuntimeSettingsSnapshot::min_clip_secs`], default 0 = off), size cap / reserved
/// disk space. Cheap deterministic checks run first; the disk probe (a syscall) runs last.
fn admit(
    rt: &RuntimeSettingsSnapshot,
    frames: u64,
    sample_rate: u32,
    payload_bytes: u64,
) -> Result<(), SkipReason> {
    if !rt.enabled {
        return Err(SkipReason::Disabled);
    }
    if sample_rate == 0 || frames == 0 {
        return Err(SkipReason::Empty);
    }
    if rt.min_entry_bytes > 0 && payload_bytes < rt.min_entry_bytes {
        return Err(SkipReason::TooSmall);
    }
    if rt.min_clip_secs > 0.0 && (frames as f64 / sample_rate as f64) < rt.min_clip_secs {
        return Err(SkipReason::TooShort);
    }
    if rt.max_entry_bytes > 0 && payload_bytes > rt.max_entry_bytes {
        return Err(SkipReason::TooLarge);
    }
    if rt.min_free_disk_bytes > 0 {
        if let Some(free) = available_disk_bytes(&rt.base_dir) {
            if free < rt.min_free_disk_bytes {
                return Err(SkipReason::LowDiskSpace);
            }
        }
    }
    Ok(())
}

fn dispatch(entry: writer::PendingEntry, rt: &RuntimeSettingsSnapshot) {
    match rt.write_mode {
        WriteMode::Immediate => writer::enqueue(entry),
        WriteMode::OnExit | WriteMode::Manual => {
            let mut pending = pending_queue().lock_or_recover();
            pending.bytes = pending.bytes.saturating_add(entry.bytes);
            pending.entries.push_back(entry);
            // Buffer cap: keeps the "write at exit" mode from eating all memory in long sessions.
            const MAX_PENDING_BYTES: u64 = 512 * 1024 * 1024;
            while pending.bytes > MAX_PENDING_BYTES {
                match pending.entries.pop_front() {
                    Some(dropped) => pending.bytes = pending.bytes.saturating_sub(dropped.bytes),
                    None => break,
                }
            }
        }
    }
}

struct PendingQueue {
    entries: VecDeque<writer::PendingEntry>,
    bytes: u64,
}

static PENDING: OnceLock<Mutex<PendingQueue>> = OnceLock::new();

fn pending_queue() -> &'static Mutex<PendingQueue> {
    PENDING.get_or_init(|| {
        Mutex::new(PendingQueue {
            entries: VecDeque::new(),
            bytes: 0,
        })
    })
}

/// Hands the buffered queue (`onExit` / `manual` modes) to the writer thread.
pub fn flush_pending() {
    let drained: Vec<writer::PendingEntry> = {
        let mut pending = pending_queue().lock_or_recover();
        let entries: Vec<_> = pending.entries.drain(..).collect();
        pending.bytes = 0;
        entries
    };
    for entry in drained {
        writer::enqueue(entry);
    }
}

/// Waits for the write queue to drain (call before exit; flushes the buffered queue first).
pub fn flush_blocking(timeout: Duration) -> bool {
    flush_pending();
    writer::flush_blocking(timeout)
}

/// Result of one process-boundary flush.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FlushStats {
    /// Entries moved from the in-process `onExit` / `manual` queue to the writer.
    pub flushed_entries: usize,
    /// Total payload bytes of those entries.
    pub flushed_bytes: u64,
}

/// Drain the buffered (`onExit` / `manual`) queue and wait for the writer thread
/// to confirm the drain.
///
/// The App flushes through its own exit lifecycle. A one-shot headless process
/// has no such lifecycle: with `writeMode=manual`/`onExit` every rendered entry
/// would be discarded at process exit and the next process could never reuse
/// it (a successful `wait-ready` would be followed by `RENDER_NOT_READY`).
/// Call this at command boundaries only — never from an audio thread.
///
/// `Err` means the writer did not acknowledge within `timeout`; callers log a
/// warning and keep the already-computed in-memory result.
pub fn flush_pending_blocking(timeout: Duration) -> Result<FlushStats, String> {
    let (flushed_entries, flushed_bytes) = {
        let mut pending = pending_queue().lock_or_recover();
        let entries: Vec<_> = pending.entries.drain(..).collect();
        let bytes = pending.bytes;
        pending.bytes = 0;
        let count = entries.len();
        for entry in entries {
            writer::enqueue(entry);
        }
        (count, bytes)
    };
    if writer::flush_blocking(timeout) {
        Ok(FlushStats {
            flushed_entries,
            flushed_bytes,
        })
    } else {
        Err(format!(
            "render cache writer did not acknowledge flush within {} ms",
            timeout.as_millis()
        ))
    }
}

#[derive(Debug, Clone)]
pub struct KindStats {
    pub kind: &'static str,
    pub entries: u64,
    pub bytes: u64,
}

/// Cache statistics (panel display + hit rate).
#[derive(Debug, Clone)]
pub struct CacheStats {
    pub enabled: bool,
    pub dir: String,
    pub writable: bool,
    pub total_bytes: u64,
    pub entries: u64,
    pub by_kind: Vec<KindStats>,
    pub session_hits: u64,
    pub session_misses: u64,
    pub session_stored: u64,
    pub session_write_errors: u64,
    /// Entries admitted and queued for writing in this session.
    pub session_accepted: u64,
    pub max_size_bytes: u64,
    pub max_age_days: u64,
}

#[derive(Debug, Clone)]
pub enum ClearScope {
    All,
    CurrentProject,
    /// Entries not written for more than `days` days.
    OlderThan(u64),
    /// Entries with a sample rate other than the given one.
    OtherSampleRates(u32),
}

#[derive(Debug, Clone, Default)]
pub struct ClearReport {
    pub files: u64,
    pub bytes: u64,
}

/// Collects statistics (scans directories and reads headers; low-frequency).
pub fn stats() -> CacheStats {
    let rt = runtime_snapshot();
    let store = Store::new(rt.base_dir.clone());
    let report = store.scan();
    let admission = admission_counters();

    let mut rendered = (0u64, 0u64);
    let mut noise = (0u64, 0u64);
    for entry in &report.entries {
        let slot = match entry.kind {
            EntryKind::Rendered => &mut rendered,
            EntryKind::Noise => &mut noise,
            // Deprecated tension variant: old files still use disk (reclaimed by `clear_all`) but
            // count toward no category of the statistics panel.
            EntryKind::DeprecatedTension => continue,
        };
        slot.0 += 1;
        slot.1 += entry.bytes;
    }

    CacheStats {
        enabled: rt.enabled,
        dir: rt.base_dir.display().to_string(),
        writable: ensure_writable(&rt.base_dir),
        total_bytes: report.total_bytes(),
        entries: report.entries.len() as u64,
        by_kind: vec![
            KindStats {
                kind: EntryKind::Rendered.display_name(),
                entries: rendered.0,
                bytes: rendered.1,
            },
            KindStats {
                kind: EntryKind::Noise.display_name(),
                entries: noise.0,
                bytes: noise.1,
            },
        ],
        session_hits: SESSION_HITS.load(Ordering::Relaxed),
        session_misses: SESSION_MISSES.load(Ordering::Relaxed),
        session_stored: SESSION_STORED.load(Ordering::Relaxed),
        session_write_errors: SESSION_WRITE_ERRORS.load(Ordering::Relaxed),
        session_accepted: admission.accepted,
        max_size_bytes: rt.max_size_bytes,
        max_age_days: rt.max_age_secs / 86_400,
    }
}

/// Runs a cleanup.
pub fn clear(scope: ClearScope) -> ClearReport {
    let rt = runtime_snapshot();
    let store = Store::new(rt.base_dir.clone());
    let (files, bytes) = match scope {
        ClearScope::All => store.clear_all(),
        ClearScope::CurrentProject => {
            let id = current_project_id();
            if id == 0 {
                (0, 0)
            } else {
                store.clear_matching(|entry| entry.project_id == id)
            }
        }
        ClearScope::OlderThan(days) => store.prune_older_than(days.saturating_mul(86_400)),
        ClearScope::OtherSampleRates(sample_rate) => {
            store.clear_matching(|entry| entry.sample_rate != sample_rate)
        }
    };
    // Realign the writer thread's watermark accounting with the actual disk state.
    writer::enqueue_evict();
    ClearReport { files, bytes }
}

/// Probes the free bytes of the volume holding `path` (`None` on failure = "unknown").
#[cfg(target_os = "windows")]
fn available_disk_bytes(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut free: u64 = 0;
    let ok = unsafe { GetDiskFreeSpaceExW(PCWSTR(wide.as_ptr()), Some(&mut free), None, None) };
    ok.ok()?;
    Some(free)
}

#[cfg(unix)]
fn available_disk_bytes(path: &Path) -> Option<u64> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let c_path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) } != 0 {
        return None;
    }
    Some(stat.f_bavail as u64 * stat.f_bsize as u64)
}

#[cfg(not(any(target_os = "windows", unix)))]
fn available_disk_bytes(_path: &Path) -> Option<u64> {
    None
}

/// Whether the directory is writable (created if missing).
fn ensure_writable(dir: &Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(".hsrc-probe");
    match std::fs::write(&probe, b"ok") {
        Ok(()) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests;
