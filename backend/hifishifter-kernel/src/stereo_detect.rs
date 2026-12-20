//! Fake-stereo (L/R effectively identical) detection and verdict memoization.
//!
//! This module is the only place that defines what "L/R identical" means; callers consume
//! [`ChannelVerdict`] and must not re-implement the comparison.
//!
//! Design notes: docs/backend/hifishifter-kernel/stereo_detect.md

use crate::sync::RwLockExt;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{OnceLock, RwLock};

// --- Verdict ---

/// Channel-identity verdict for one media file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelVerdict {
    /// Mono source (`channels < 2`): nothing to convert, not counted as fake stereo.
    Mono,
    /// L/R differ materially (true stereo).
    TrueStereo,
    /// L/R match within tolerance (fake stereo): folding to mono loses nothing.
    FakeStereo,
    /// Undecidable (decode failure / no valid samples): callers keep the source as is.
    Unknown,
}

// --- Detection options ---

/// Sampling detection parameters; fields mirror `config::ChannelImportPolicy` (numbers only,
/// the mode is the caller's decision).
#[derive(Debug, Clone, PartialEq)]
pub struct DetectOptions {
    /// Duration of each sampling window (seconds).
    pub window_sec: f64,
    /// Number of sampling windows; `0` = no sampling, scan the whole region.
    pub window_count: usize,
    /// Per-sample absolute-difference tolerance. No separate RMS threshold is needed:
    /// if every sample is within tolerance the RMS difference is too (`rms <= max|d|`).
    pub tolerance: f32,
    /// Total decode budget (seconds) for non-WAV containers. Must be part of
    /// [`Self::signature`]: different budgets cover different regions, so verdicts must not
    /// substitute for each other. See the docs page for the seek vs sequential semantics.
    pub container_budget_sec: f64,
}

/// Default container decode budget (background scan / whole-project migration): 30 minutes.
pub const DEFAULT_CONTAINER_BUDGET_SEC: f64 = 1800.0;

/// Container decode budget for paths where the user is waiting (import). Import runs
/// synchronously on the command thread; undecided results are completed by the background scan.
pub const IMPORT_CONTAINER_BUDGET_SEC: f64 = 30.0;

/// Default tolerance: 1% of full scale (about -40 dBFS), enough to cover lossy-codec
/// (e.g. mp3 joint stereo) residue while true stereo differs by orders of magnitude more.
pub const DEFAULT_TOLERANCE: f32 = 0.01;

impl Default for DetectOptions {
    fn default() -> Self {
        Self {
            window_sec: 0.25,
            window_count: 12,
            tolerance: DEFAULT_TOLERANCE,
            container_budget_sec: DEFAULT_CONTAINER_BUDGET_SEC,
        }
    }
}

impl DetectOptions {
    /// Normalizes: clamps to meaningful ranges (same as `ChannelImportPolicy::normalized`).
    pub fn normalized(&self) -> Self {
        Self {
            window_sec: if self.window_sec.is_finite() {
                self.window_sec.clamp(0.05, 5.0)
            } else {
                0.25
            },
            window_count: self.window_count.min(256),
            tolerance: if self.tolerance.is_finite() {
                // Same as `ChannelImportPolicy::normalized`: [0, 1] (full scale).
                self.tolerance.clamp(0.0, 1.0)
            } else {
                // Non-finite values (NaN/Inf) fall back to the default tolerance, as in the
                // policy layer.
                DEFAULT_TOLERANCE
            },
            container_budget_sec: if self.container_budget_sec.is_finite() {
                self.container_budget_sec
                    .clamp(0.0, DEFAULT_CONTAINER_BUDGET_SEC)
            } else {
                DEFAULT_CONTAINER_BUDGET_SEC
            },
        }
    }

    /// Returns a copy with another container decode budget (import uses a short one).
    pub fn with_container_budget_sec(mut self, sec: f64) -> Self {
        self.container_budget_sec = sec;
        self.normalized()
    }

    /// Policy signature: any parameter change must yield a different value to invalidate
    /// old cached verdicts.
    pub fn signature(&self) -> u64 {
        let n = self.normalized();
        let mut h: u64 = 14695981039346656037u64;
        let mut mix = |bytes: &[u8]| {
            for &b in bytes {
                h ^= b as u64;
                h = h.wrapping_mul(1099511628211u64);
            }
        };
        mix(&n.window_sec.to_bits().to_le_bytes());
        mix(&(n.window_count as u64).to_le_bytes());
        mix(&n.tolerance.to_bits().to_le_bytes());
        mix(&n.container_budget_sec.to_bits().to_le_bytes());
        h
    }
}

// --- Pure detection core ---

/// Per-frame difference accumulator. Rule: per-frame absolute difference <= tolerance (any
/// excess vetoes; erring on the side of not folding). Also counts excess frames and the max
/// difference, which form the [`VerdictDetail`] evidence.
#[derive(Debug, Default, Clone, Copy)]
struct DiffAcc {
    frames: u64,
    violating: u64,
    max_abs_diff: f32,
}

impl DiffAcc {
    /// Accumulates one frame; returns whether it is within tolerance.
    #[inline]
    fn push(&mut self, l: f32, r: f32, tolerance: f32) {
        self.frames += 1;
        let diff = (l - r).abs();
        if diff > tolerance {
            self.violating += 1;
        }
        if diff > self.max_abs_diff {
            self.max_abs_diff = diff;
        }
    }
}

/// Full result of one detection: verdict plus supporting evidence (excess sample count / max
/// difference). The evidence is cached with the verdict, so cache hits carry it too.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VerdictDetail {
    pub verdict: ChannelVerdict,
    /// Frames actually compared.
    pub frames_compared: u64,
    /// Frames over tolerance (`|L-R| > tolerance`).
    pub violating_frames: u64,
    /// Largest absolute difference observed.
    pub max_abs_diff: f32,
}

impl VerdictDetail {
    /// Zero-evidence placeholder for non-decisive verdicts (mono / undecidable).
    pub fn bare(verdict: ChannelVerdict) -> Self {
        Self {
            verdict,
            frames_compared: 0,
            violating_frames: 0,
            max_abs_diff: 0.0,
        }
    }

    /// Fraction of samples over tolerance (`0.0..=1.0`); 0 when there are none.
    pub fn violating_ratio(self) -> f64 {
        if self.frames_compared == 0 {
            0.0
        } else {
            self.violating_frames as f64 / self.frames_compared as f64
        }
    }
}

/// Decides whether the L/R of interleaved PCM match within tolerance. Test-only: production
/// calls [`compare_frames`] + [`finalize`] directly, across several decode buffers.
#[cfg(test)]
pub fn analyze_interleaved(
    pcm: &[f32],
    channels: u16,
    sample_rate: u32,
    opts: &DetectOptions,
) -> ChannelVerdict {
    analyze_interleaved_detailed(pcm, channels, sample_rate, opts).verdict
}

/// Evidence-carrying variant of [`analyze_interleaved`] (also test-only).
#[cfg(test)]
pub fn analyze_interleaved_detailed(
    pcm: &[f32],
    channels: u16,
    sample_rate: u32,
    opts: &DetectOptions,
) -> VerdictDetail {
    if channels < 2 {
        return VerdictDetail::bare(ChannelVerdict::Mono);
    }
    let ch = channels as usize;
    let frames = pcm.len() / ch;
    if frames == 0 {
        return VerdictDetail::bare(ChannelVerdict::Unknown);
    }

    let opts = opts.normalized();
    let mut acc = DiffAcc::default();

    for (start, len) in sample_windows(frames, sample_rate, &opts) {
        let last = (start + len).min(frames);
        compare_frames(pcm, ch, start, last, opts.tolerance, &mut acc);
    }
    finalize(acc)
}

/// Compares L/R over frames `[first, last)`, accumulating evidence into `acc`.
fn compare_frames(
    pcm: &[f32],
    channels: usize,
    first: usize,
    last: usize,
    tolerance: f32,
    acc: &mut DiffAcc,
) {
    for f in first..last {
        let base = f * channels;
        if base + 1 >= pcm.len() {
            break;
        }
        acc.push(pcm[base], pcm[base + 1], tolerance);
    }
}

/// Computes sampling windows (frame index ranges) within `frames` frames.
///
/// - `window_count == 0`: one window covers all frames (full scan).
/// - total window length >= region length: one window covers all frames.
/// - otherwise `window_count` windows spread evenly, the last right-aligned to the region
///   end so the tail is checked too.
fn sample_windows(frames: usize, sample_rate: u32, opts: &DetectOptions) -> Vec<(usize, usize)> {
    if frames == 0 {
        return Vec::new();
    }
    if opts.window_count == 0 {
        return vec![(0, frames)];
    }

    let sr = if sample_rate == 0 {
        44_100
    } else {
        sample_rate
    } as f64;
    let win = ((opts.window_sec * sr).round() as usize).max(1);
    let count = opts.window_count.max(1);

    if win >= frames || count == 1 {
        return vec![(0, frames)];
    }

    let span = frames - win;
    let mut out = Vec::with_capacity(count);
    let mut last_start = None;
    for i in 0..count {
        // Integer interpolation avoids drift from repeated float accumulation.
        let start = span.saturating_mul(i) / (count - 1);
        if last_start == Some(start) {
            continue;
        }
        last_start = Some(start);
        out.push((start, win));
    }
    out
}

// --- Verdict cache ---

/// Verdict cache key. Must contain the content fingerprint (`mtime` has one-second
/// resolution), the policy signature (settings changes invalidate) and the region (a verdict
/// only covers the given region).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct VerdictKey {
    /// Lower-cased normalized absolute path.
    pub path: String,
    /// Source content fingerprint (FNV-1a of head + tail + size).
    pub fingerprint: Option<u64>,
    pub channels: u16,
    pub sample_rate: u32,
    /// Source-domain region quantized to ms `(start, end)`; `None` = whole file. Quantizing
    /// avoids float noise causing permanent misses (same as `synth_clip_cache::source_range_q`).
    pub region_q: Option<(i64, i64)>,
    /// Policy signature ([`DetectOptions::signature`]).
    pub policy_sig: u64,
}

impl VerdictKey {
    pub fn new(
        path: &Path,
        fingerprint: Option<u64>,
        channels: u16,
        sample_rate: u32,
        region: Option<(f64, f64)>,
        opts: &DetectOptions,
    ) -> Self {
        Self {
            path: normalize_path_key(path),
            fingerprint,
            channels,
            sample_rate,
            region_q: quantize_region(region),
            policy_sig: opts.signature(),
        }
    }
}

/// Source-domain seconds region -> ms quantization (same as `synth_clip_cache::source_range_q`).
pub fn quantize_region(region: Option<(f64, f64)>) -> Option<(i64, i64)> {
    region.map(|(s, e)| {
        let q = |v: f64| {
            if v.is_finite() {
                (v * 1000.0).round() as i64
            } else {
                0
            }
        };
        (q(s), q(e))
    })
}

fn normalize_path_key(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/").to_lowercase()
}

/// Cache capacity: cleared wholesale when exceeded (entries are tiny and detection is cheap
/// compared with maintaining an LRU); bounds growth in long sessions.
const VERDICT_CACHE_CAPACITY: usize = 4096;

fn verdict_cache() -> &'static RwLock<HashMap<VerdictKey, VerdictDetail>> {
    static CACHE: OnceLock<RwLock<HashMap<VerdictKey, VerdictDetail>>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

pub fn verdict_cache_get(key: &VerdictKey) -> Option<VerdictDetail> {
    verdict_cache().read_or_recover().get(key).copied()
}

pub fn verdict_cache_put(key: VerdictKey, detail: VerdictDetail) {
    let mut cache = verdict_cache().write_or_recover();
    if cache.len() >= VERDICT_CACHE_CAPACITY && !cache.contains_key(&key) {
        cache.clear();
    }
    cache.insert(key, detail);
}

#[cfg(test)]
pub fn verdict_cache_clear() {
    verdict_cache().write_or_recover().clear();
}

/// Test-only: serializes all tests that touch the global verdict cache (a process-wide
/// singleton; parallel clear/insert/query sequences would eat each other's entries).
#[cfg(test)]
fn verdict_cache_test_lock() -> std::sync::MutexGuard<'static, ()> {
    use crate::sync::MutexExt;
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
        .lock_or_recover()
}

// --- Media file detection (sampled decode) ---

/// Decides L/R identity of a media file within a source-domain region (cache first, decode on
/// a miss; the import / scan hot path). `region` is in seconds (`None` = whole file).
///
/// Decodes audio: never call while holding the global timeline lock (slow disks can take
/// hundreds of ms).
pub fn verdict_for_file(
    path: &Path,
    region: Option<(f64, f64)>,
    opts: &DetectOptions,
) -> ChannelVerdict {
    verdict_for_file_detailed(path, region, opts).verdict
}

/// Evidence-carrying variant of [`verdict_for_file`].
pub fn verdict_for_file_detailed(
    path: &Path,
    region: Option<(f64, f64)>,
    opts: &DetectOptions,
) -> VerdictDetail {
    verdict_for_regions_detailed(path, &[region], opts)
        .into_iter()
        .next()
        .unwrap_or(VerdictDetail::bare(ChannelVerdict::Unknown))
}

/// Batch detection for several consumed regions of one file (I/O de-duplication entry for
/// scan / migration). Semantics match calling [`verdict_for_file`] per region; only the I/O
/// is shared (WAV opened once, non-WAV decoded once, probe + fingerprint once per file).
///
/// If the fingerprint cannot be read, the batch is still decoded but the cache is neither
/// read nor written (a `fingerprint: None` key could hit a stale verdict after the file was
/// replaced). The result matches `regions` one to one.
pub fn verdict_for_regions(
    path: &Path,
    regions: &[Option<(f64, f64)>],
    opts: &DetectOptions,
) -> Vec<ChannelVerdict> {
    verdict_for_regions_detailed(path, regions, opts)
        .into_iter()
        .map(|detail| detail.verdict)
        .collect()
}

/// Evidence-carrying variant of [`verdict_for_regions`] (evidence is cached with the verdict).
pub fn verdict_for_regions_detailed(
    path: &Path,
    regions: &[Option<(f64, f64)>],
    opts: &DetectOptions,
) -> Vec<VerdictDetail> {
    let opts = opts.normalized();
    let mut out = vec![VerdictDetail::bare(ChannelVerdict::Unknown); regions.len()];
    if regions.is_empty() || !path.exists() {
        return out;
    }

    // Probe head + fingerprint once per file; if unreadable, decode as usual without cache I/O.
    let key_base: Option<(u16, u32, u64)> = match (
        crate::audio_utils::try_read_audio_header_only(path),
        crate::audio_utils::compute_file_fingerprint(path),
    ) {
        (Some(header), Some(fingerprint)) => {
            Some((header.channels, header.sample_rate, fingerprint))
        }
        _ => None,
    };

    // Cache hits are used directly; misses are collected for one shared I/O pass.
    let mut pending_indices: Vec<usize> = Vec::with_capacity(regions.len());
    let mut pending_regions: Vec<Option<(f64, f64)>> = Vec::with_capacity(regions.len());
    for (i, region) in regions.iter().enumerate() {
        let mut hit = None;
        if let Some((channels, sample_rate, fingerprint)) = key_base {
            let key = VerdictKey::new(
                path,
                Some(fingerprint),
                channels,
                sample_rate,
                *region,
                &opts,
            );
            hit = verdict_cache_get(&key);
        }
        match hit {
            Some(detail) => out[i] = detail,
            None => {
                pending_indices.push(i);
                pending_regions.push(*region);
            }
        }
    }
    if pending_indices.is_empty() {
        return out;
    }

    // WAV takes the hound fast path (seekable); WAVs hound cannot read (8-bit / 64-bit float /
    // misleading extension) return `None` and fall back to Symphonia.
    let details = if is_wav(path) {
        match analyze_wav_regions(path, &pending_regions, &opts) {
            Some(details) => details,
            None => analyze_other_container_regions(path, &pending_regions, &opts),
        }
    } else {
        analyze_other_container_regions(path, &pending_regions, &opts)
    };

    for (k, &i) in pending_indices.iter().enumerate() {
        let detail = details
            .get(k)
            .copied()
            .unwrap_or(VerdictDetail::bare(ChannelVerdict::Unknown));
        out[i] = detail;
        // Only decisive verdicts are cached: Unknown may be a transient read failure, and
        // caching it would permanently block later detection.
        if detail.verdict != ChannelVerdict::Unknown {
            if let Some((channels, sample_rate, fingerprint)) = key_base {
                verdict_cache_put(
                    VerdictKey::new(
                        path,
                        Some(fingerprint),
                        channels,
                        sample_rate,
                        pending_regions[k],
                        &opts,
                    ),
                    detail,
                );
            }
        }
    }
    out
}

/// Whether the path has a `.wav` extension.
fn is_wav(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("wav"))
        .unwrap_or(false)
}

/// WAV: samples evenly spaced windows per `region`, seeking to each. Batch entry (the file
/// is opened once).
///
/// Returns `None` when hound cannot read this WAV's sample format (8-bit int, 64-bit float,
/// or non-WAV content with a .wav extension) so the caller falls back to Symphonia instead
/// of silently treating it as unreadable.
fn analyze_wav_regions(
    path: &Path,
    regions: &[Option<(f64, f64)>],
    opts: &DetectOptions,
) -> Option<Vec<VerdictDetail>> {
    use hound::SampleFormat;
    use hound::WavReader;

    let mut reader = WavReader::open(path).ok()?;
    let spec = reader.spec();
    // hound reads only i16 / i32 / f32 samples; other bit depths go to Symphonia.
    let readable = matches!(
        (spec.sample_format, spec.bits_per_sample),
        (SampleFormat::Int, 16)
            | (SampleFormat::Int, 24)
            | (SampleFormat::Int, 32)
            | (SampleFormat::Float, 32)
    );
    if !readable {
        return None;
    }
    if spec.channels < 2 {
        return Some(vec![
            VerdictDetail::bare(ChannelVerdict::Mono);
            regions.len()
        ]);
    }

    let total_frames = reader.duration() as u64;
    if total_frames == 0 {
        return Some(vec![
            VerdictDetail::bare(ChannelVerdict::Unknown);
            regions.len()
        ]);
    }
    let sample_rate = spec.sample_rate;

    let mut out = vec![VerdictDetail::bare(ChannelVerdict::Unknown); regions.len()];
    for (i, region) in regions.iter().enumerate() {
        out[i] = analyze_wav_region(&mut reader, &spec, total_frames, sample_rate, *region, opts);
    }
    Some(out)
}

/// WAV single-region detection (the reader is opened by the batch entry and reused; `seek`
/// is absolute, so sharing between regions is safe). On a mid-way read failure, already
/// compared windows stay valid but incomplete coverage may only yield `TrueStereo`
/// (see [`degrade_incomplete`]).
fn analyze_wav_region(
    reader: &mut hound::WavReader<std::io::BufReader<std::fs::File>>,
    spec: &hound::WavSpec,
    total_frames: u64,
    sample_rate: u32,
    region: Option<(f64, f64)>,
    opts: &DetectOptions,
) -> VerdictDetail {
    use hound::SampleFormat;

    let (region_start, region_end) = resolve_region(region, total_frames, sample_rate);
    let region_frames = region_end.saturating_sub(region_start);
    if region_frames == 0 {
        return VerdictDetail::bare(ChannelVerdict::Unknown);
    }

    let mut acc = DiffAcc::default();
    let mut complete = true;
    for (offset, len) in sample_windows(region_frames as usize, sample_rate, opts) {
        let start = region_start + offset as u64;
        let start = start.min(total_frames.saturating_sub(1));
        let len = len.min((total_frames - start) as usize);
        if len == 0 {
            continue;
        }
        if reader.seek(start as u32).is_err() {
            complete = false;
            break;
        }

        // Sample format only affects how a window is read, not how it is compared.
        let mut scratch: Vec<f32> = Vec::with_capacity(len * 2);
        let read_ok = match (spec.sample_format, spec.bits_per_sample) {
            (SampleFormat::Int, 16) => {
                let scale = 1.0 / (i16::MAX as f32);
                read_window(reader, len, spec.channels, &mut scratch, |s: i16| {
                    s as f32 * scale
                })
            }
            (SampleFormat::Int, 24) => {
                // hound returns 24-bit as a sign-extended i32; normalizing by i32::MAX would
                // shrink the signal ~256x (near silence).
                let scale = 1.0 / ((1u32 << 23) as f32);
                read_window(reader, len, spec.channels, &mut scratch, |s: i32| {
                    s as f32 * scale
                })
            }
            (SampleFormat::Int, 32) => {
                let scale = 1.0 / (i32::MAX as f32);
                read_window(reader, len, spec.channels, &mut scratch, |s: i32| {
                    s as f32 * scale
                })
            }
            (SampleFormat::Float, 32) => {
                read_window(reader, len, spec.channels, &mut scratch, |s: f32| s)
            }
            _ => {
                complete = false;
                break;
            }
        };
        if !read_ok {
            complete = false;
            break;
        }
        let frames_read = scratch.len() / 2;
        compare_frames(&scratch, 2, 0, frames_read, opts.tolerance, &mut acc);
    }

    let detail = finalize(acc);
    if complete {
        detail
    } else {
        degrade_incomplete(detail)
    }
}

/// Window plan of one container detection: region -> window indices -> absolute-frame windows.
struct ContainerWindowPlan {
    /// All windows (concatenated in region order, absolute frame positions).
    windows: Vec<(u64, usize)>,
    /// Which windows region i uses (indices into `windows`).
    region_windows: Vec<Vec<usize>>,
    /// Whether region i had windows dropped.
    region_truncated: Vec<bool>,
}

/// Plans windows per region; `budget_frames` is the reachable upper bound (not the total
/// budget). The sequential path passes the real budget; the seek path passes `u64::MAX`
/// (the caller accounts for the total budget).
fn plan_container_regions(
    regions: &[Option<(f64, f64)>],
    total_frames: u64,
    budget_frames: u64,
    sample_rate: u32,
    opts: &DetectOptions,
) -> ContainerWindowPlan {
    // Truncation is tracked per region: never merge it into a file-level flag, or one
    // unreadable region would degrade every other region of the same file.
    let mut windows: Vec<(u64, usize)> = Vec::new();
    let mut region_windows: Vec<Vec<usize>> = Vec::with_capacity(regions.len());
    let mut region_truncated: Vec<bool> = Vec::with_capacity(regions.len());
    for region in regions {
        let (region_start, region_end) = resolve_region(*region, total_frames, sample_rate);
        let (planned, was_truncated) = plan_region_windows(
            region_start,
            region_end,
            total_frames,
            budget_frames,
            sample_rate,
            opts,
        );
        let mut indices = Vec::with_capacity(planned.len());
        for window in planned {
            indices.push(windows.len());
            windows.push(window);
        }
        region_windows.push(indices);
        region_truncated.push(was_truncated);
    }
    ContainerWindowPlan {
        windows,
        region_windows,
        region_truncated,
    }
}

/// Per-region aggregation: compares the region's own windows and degrades via
/// [`degrade_incomplete`] when coverage is incomplete. Shared by the sequential and seek
/// paths, so how data is fetched never leaks into how it is judged.
fn aggregate_region_windows(
    plan: &ContainerWindowPlan,
    harvested: &[Option<(Vec<f32>, u16)>],
    region_count: usize,
    tolerance: f32,
) -> Vec<VerdictDetail> {
    let mut out = vec![VerdictDetail::bare(ChannelVerdict::Unknown); region_count];
    for (region_index, indices) in plan.region_windows.iter().enumerate() {
        if indices.is_empty() {
            continue;
        }
        let mut acc = DiffAcc::default();
        let mut complete = true;
        for &window_index in indices {
            match harvested.get(window_index).and_then(|slot| slot.as_ref()) {
                Some((pcm, channels)) => {
                    let ch = (*channels).max(1) as usize;
                    let frames = pcm.len() / ch;
                    compare_frames(pcm, ch, 0, frames, tolerance, &mut acc);
                }
                // Not received => decode did not reach it / failed midway => unexamined.
                None => complete = false,
            }
        }
        let detail = finalize(acc);
        // Degrade only when this region's own coverage is incomplete; other regions'
        // truncation is irrelevant.
        out[region_index] = if complete && !plan.region_truncated[region_index] {
            detail
        } else {
            degrade_incomplete(detail)
        };
    }
    out
}

/// Warm-up margin (seconds) for seek sampling: lossy codecs need some frames after a seek
/// before samples are correct (mp3 bit reservoir, AAC overlap).
const SEEK_PRIMING_SEC: f64 = 0.30;

/// Whether a landing point is acceptable: at most one window length of deviation (requested
/// start + `align_tolerance`). Pure so tests can pin the boundary (exactly one window
/// accepted, more rejected).
fn seek_landing_within_tolerance(landed: u64, start: u64, align_tolerance: u64) -> bool {
    landed <= start.saturating_add(align_tolerance)
}

/// Prefers seek sampling; returns `None` when not applicable so the caller falls back to
/// the sequential path. All-or-nothing: if any window is missing or lands more than one
/// window length late, the whole path is discarded (a silent seek-to-start would sample the
/// same audio for every window and misjudge true stereo as foldable).
fn analyze_container_regions_by_seek(
    path: &Path,
    regions: &[Option<(f64, f64)>],
    opts: &DetectOptions,
    total_frames: u64,
    sample_rate: u32,
    budget_frames: u64,
) -> Option<Vec<VerdictDetail>> {
    // Fully reachable plan: windows are not position-limited (the point of seeking).
    let plan = plan_container_regions(regions, total_frames, u64::MAX, sample_rate, opts);
    if plan.windows.is_empty() {
        return None;
    }

    let window_frames = ((opts.window_sec * sample_rate as f64).round() as u64).max(1);
    let priming_frames = ((SEEK_PRIMING_SEC * sample_rate as f64).round() as u64).max(1);

    // Cost: each window ~ window length + warm-up. Skip this path if over budget, otherwise a
    // maxed window_count would turn one detection into hundreds of seeks.
    let per_window = window_frames.saturating_add(priming_frames);
    if per_window.saturating_mul(plan.windows.len() as u64) > budget_frames {
        return None;
    }

    // Landing tolerance = one window length: coarse seek may land nearby, which barely affects
    // the L/R statistic; farther means sampling other audio.
    let align_tolerance = window_frames;
    let decode_cap = (align_tolerance + window_frames + priming_frames * 2) as usize;

    let mut harvested: Vec<Option<(Vec<f32>, u16)>> = vec![None; plan.windows.len()];
    let starts = crate::media::visit_media_audio_windows_by_seek(
        path,
        None,
        &plan.windows,
        sample_rate,
        decode_cap,
        &mut |index, pcm, channels, _rate| {
            if let Some(slot) = harvested.get_mut(index) {
                *slot = Some((pcm.to_vec(), channels));
            }
            Ok(())
        },
    )
    .ok()?;

    for (index, (start, _len)) in plan.windows.iter().enumerate() {
        let landed = starts.get(index).copied().flatten()?;
        if !seek_landing_within_tolerance(landed, *start, align_tolerance) {
            return None;
        }
    }

    Some(aggregate_region_windows(
        &plan,
        &harvested,
        regions.len(),
        opts.tolerance,
    ))
}

/// Non-WAV containers: two-tier data retrieval, one shared detection. Tier 1 seeks to each
/// sampling window ([`analyze_container_regions_by_seek`]); tier 2 (fallback) decodes
/// sequentially once, harvesting windows on the way, bounded by
/// [`DetectOptions::container_budget_sec`]. Both feed [`aggregate_region_windows`].
/// Incomplete coverage may only yield `TrueStereo` (see [`degrade_incomplete`]). Regions
/// are grouped per file so decode cost scales with the number of files.
fn analyze_other_container_regions(
    path: &Path,
    regions: &[Option<(f64, f64)>],
    opts: &DetectOptions,
) -> Vec<VerdictDetail> {
    let unknown = || vec![VerdictDetail::bare(ChannelVerdict::Unknown); regions.len()];
    let Some(header) = crate::audio_utils::try_read_audio_header_only(path) else {
        return unknown();
    };
    if header.channels < 2 {
        return vec![VerdictDetail::bare(ChannelVerdict::Mono); regions.len()];
    }

    let sample_rate = if header.sample_rate == 0 {
        44_100
    } else {
        header.sample_rate
    };
    // When total_frames is missing (some containers), estimate from duration instead of
    // giving up; region resolution only needs an accurate-enough total length.
    let total_frames = if header.total_frames > 0 {
        header.total_frames
    } else if header.duration_sec.is_finite() && header.duration_sec > 0.0 {
        (header.duration_sec * sample_rate as f64).round() as u64
    } else {
        0
    };
    if total_frames == 0 {
        return unknown();
    }

    let budget_frames = ((opts.container_budget_sec * sample_rate as f64).round() as u64).max(1);

    // 1) Try seek sampling first (cost independent of file length); None if not applicable.
    if let Some(details) = analyze_container_regions_by_seek(
        path,
        regions,
        opts,
        total_frames,
        sample_rate,
        budget_frames,
    ) {
        return details;
    }

    // 2) Fallback: single sequential decode harvesting on the way (cost scales with length,
    //    bounded by the budget).
    let plan = plan_container_regions(regions, total_frames, budget_frames, sample_rate, opts);
    if plan.windows.is_empty() {
        return unknown();
    }

    // Decode upper bound = end of the last window (take the max to be safe).
    let decode_limit = plan
        .windows
        .iter()
        .map(|(start, len)| start.saturating_add(*len as u64))
        .max()
        .unwrap_or(0)
        .min(budget_frames) as usize;

    let mut harvested: Vec<Option<(Vec<f32>, u16)>> = vec![None; plan.windows.len()];
    let _ = crate::media::visit_media_audio_windows(
        path,
        None,
        &plan.windows,
        decode_limit,
        &mut |index, pcm, channels, _sample_rate| {
            if let Some(slot) = harvested.get_mut(index) {
                *slot = Some((pcm.to_vec(), channels));
            }
            Ok(())
        },
    );

    aggregate_region_windows(&plan, &harvested, regions.len(), opts.tolerance)
}

/// Verdict degradation for incomplete coverage: only `TrueStereo` is safe to report. Folding
/// is an irreversible loss, so "not fully examined" may only lean toward not folding
/// (`Unknown` is not cached; a later scan retries with the full budget).
fn degrade_incomplete(detail: VerdictDetail) -> VerdictDetail {
    if detail.verdict == ChannelVerdict::FakeStereo {
        VerdictDetail::bare(ChannelVerdict::Unknown)
    } else {
        detail
    }
}

/// Plans harvest windows at absolute frame positions for one source-domain frame region;
/// returns `(windows, truncated)`. Windows come from [`sample_windows`] shifted to absolute
/// positions; windows past `total_frames` or ending beyond `budget_frames` are dropped and
/// set `truncated` (caller then only reports `TrueStereo`). Pure so tests can pin window
/// positions (a wrong position silently compares the wrong audio).
fn plan_region_windows(
    region_start: u64,
    region_end: u64,
    total_frames: u64,
    budget_frames: u64,
    sample_rate: u32,
    opts: &DetectOptions,
) -> (Vec<(u64, usize)>, bool) {
    let region_frames = region_end.saturating_sub(region_start);
    if region_frames == 0 {
        return (Vec::new(), false);
    }
    let mut windows = Vec::new();
    let mut truncated = false;
    for (offset, len) in sample_windows(region_frames as usize, sample_rate, opts) {
        let start = region_start.saturating_add(offset as u64);
        if start >= total_frames {
            truncated = true;
            continue;
        }
        let len = len.min((total_frames - start) as usize);
        if len == 0 {
            continue;
        }
        if start.saturating_add(len as u64) > budget_frames {
            truncated = true;
            continue;
        }
        windows.push((start, len));
    }
    (windows, truncated)
}

/// Reads `frames` frames from the current position into `out` (only the first two channels
/// of each frame are kept); returns whether anything was read. Steps by `channels` because
/// WAV samples are frame-major; downstream only consumes the first two channels. A short
/// read is not an error: what was read is still compared.
fn read_window<R, S, F>(
    reader: &mut hound::WavReader<R>,
    frames: usize,
    channels: u16,
    out: &mut Vec<f32>,
    convert: F,
) -> bool
where
    R: std::io::Read + std::io::Seek,
    S: hound::Sample,
    F: Fn(S) -> f32,
{
    let channels = channels.max(1) as usize;
    out.clear();
    out.reserve(frames * 2);
    let mut samples = reader.samples::<S>();
    for _ in 0..frames {
        let (Some(l), Some(r)) = (samples.next(), samples.next()) else {
            break;
        };
        let (Ok(l), Ok(r)) = (l, r) else {
            break;
        };
        // Skip the remaining channels of this frame to stay frame-aligned.
        for _ in 2..channels {
            if samples.next().is_none() {
                break;
            }
        }
        out.push(convert(l));
        out.push(convert(r));
    }
    !out.is_empty()
}

/// Resolves a source-domain seconds region to a frame range, clamped to `[0, total_frames)`.
fn resolve_region(region: Option<(f64, f64)>, total_frames: u64, sample_rate: u32) -> (u64, u64) {
    let sr = sample_rate.max(1) as f64;
    let (start_sec, end_sec) = region.unwrap_or((0.0, total_frames as f64 / sr));
    let to_frame = |sec: f64| -> u64 {
        if sec.is_finite() && sec > 0.0 {
            (sec * sr).round().max(0.0) as u64
        } else {
            0
        }
    };
    let start = to_frame(start_sec).min(total_frames);
    let end = to_frame(end_sec).min(total_frames).max(start);
    (start, end)
}

fn finalize(acc: DiffAcc) -> VerdictDetail {
    let verdict = if acc.frames == 0 {
        // Nothing compared (empty region / decode failure): no verdict.
        ChannelVerdict::Unknown
    } else if acc.violating == 0 {
        // Every checked sample is within tolerance.
        ChannelVerdict::FakeStereo
    } else {
        ChannelVerdict::TrueStereo
    };
    VerdictDetail {
        verdict,
        frames_compared: acc.frames,
        violating_frames: acc.violating,
        max_abs_diff: acc.max_abs_diff,
    }
}

#[cfg(test)]
mod tests;
