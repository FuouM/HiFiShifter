use crate::error_code::ErrorCode;
use crate::sync::MutexExt;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use crate::byte_budget_cache::ByteBudgetCache;
use crate::state::ClipFormantMorph;
use crate::util::numeric::{quantize_i64_saturating, quantize_u32_saturating};

const DEFAULT_CAPACITY: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FormantCacheKey {
    pub clip_id: String,
    pub source_path: PathBuf,
    pub out_rate: u32,
    pub source_start_q: i64,
    pub source_end_q: i64,
    pub reversed: bool,
    /// Channel mode (0..=4, aligned with REAPER CHANMODE): the formant input is the conditioned
    /// stereo segment, so a mode change alters the input and the key must expire with it.
    pub channel_mode: i32,
    /// Whether the input has been channel-conditioned (`condition_take_channels`). The offline
    /// domain conditions before formant while the real-time domain feeds raw stereo; the key
    /// must tell them apart (see the design notes).
    pub preconditioned: bool,
    /// Buffer-domain discriminator: `false` = real-time domain (whole file in natural order /
    /// non-Loop window slice, direction optionally pre-reversed via `reversed`); `true` = offline
    /// wrap-tiled domain (mixdown / render_single_clip). The two domains must never share an entry.
    pub tiled_wrap: bool,
    pub enabled: bool,
    pub target_f1_q: u32,
    pub target_f2_q: u32,
    pub strength_q: u32,
}

#[derive(Debug, Clone)]
pub struct FormantCacheEntry {
    pub pcm_stereo: Arc<Vec<f32>>,
    pub frames: usize,
    pub sample_rate: u32,
}

pub struct FormantCache {
    inner: ByteBudgetCache<FormantCacheKey, FormantCacheEntry>,
}

impl FormantCache {
    pub fn new(capacity: usize, budget_bytes: u64) -> Self {
        Self {
            inner: ByteBudgetCache::new(capacity, budget_bytes),
        }
    }

    pub fn get(&mut self, key: &FormantCacheKey) -> Option<&FormantCacheEntry> {
        self.inner.get(key)
    }

    pub fn insert(&mut self, key: FormantCacheKey, entry: FormantCacheEntry) {
        let weight = entry.pcm_stereo.len() as u64 * 4;
        self.inner.insert(key, entry, weight);
    }

    /// Invalidates all cache entries of the given clip_id.
    pub fn invalidate(&mut self, clip_id: &str) {
        self.inner.invalidate_where(|k| k.clip_id == clip_id);
    }
}

static GLOBAL_FORMANT_CACHE: OnceLock<Mutex<FormantCache>> = OnceLock::new();
static FORMANT_REBUILD_GENERATIONS: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();

pub fn global_formant_cache() -> &'static Mutex<FormantCache> {
    GLOBAL_FORMANT_CACHE.get_or_init(|| {
        let budget = crate::byte_budget_cache::env_cache_budget_bytes() / 8;
        Mutex::new(FormantCache::new(DEFAULT_CAPACITY, budget))
    })
}

pub fn formant_debug_enabled() -> bool {
    crate::log_policy::probes_enabled()
}

pub fn average_abs_diff(a: &[f32], b: &[f32]) -> f32 {
    let len = a.len().min(b.len());
    if len == 0 {
        return 0.0;
    }
    a.iter()
        .zip(b.iter())
        .take(len)
        .map(|(lhs, rhs)| (lhs - rhs).abs())
        .sum::<f32>()
        / len as f32
}

pub fn formant_debug_log(message: impl AsRef<str>) {
    if !formant_debug_enabled() {
        return;
    }
    // Only the unified log channel (no second file in the temp directory outside level/rotation
    // control).
    log::debug!("[formant] {}", message.as_ref());
}

fn global_formant_rebuild_generations() -> &'static Mutex<HashMap<String, u64>> {
    FORMANT_REBUILD_GENERATIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Clears the formant rebuild generation table. It is indexed by clip_id and only grows (entries
/// are overwritten only when the clip is rebuilt again), so entries of old projects linger and
/// grow without bound under frequent project imports.
pub fn clear_formant_rebuild_generations() {
    if let Ok(mut map) = global_formant_rebuild_generations().lock() {
        map.clear();
    }
}

/// Clears only the generation entries of the given clips (used when a document closes). The
/// table is process-wide and one process can have several projects open (multiple ARA documents);
/// clearing the whole table would erase the live generations of a project still being edited, and
/// its background rebuilds would silently give up (see the design notes).
pub fn forget_formant_rebuild_generations<'a>(clip_ids: impl IntoIterator<Item = &'a str>) {
    let Ok(mut map) = global_formant_rebuild_generations().lock() else {
        return;
    };
    for clip_id in clip_ids {
        map.remove(clip_id);
    }
}

pub fn make_formant_cache_key(
    clip_id: &str,
    source_path: &Path,
    out_rate: u32,
    source_start_sec: f64,
    source_end_sec: f64,
    reversed: bool,
    channel_mode: i32,
    preconditioned: bool,
    tiled_wrap: bool,
    params: &ClipFormantMorph,
) -> FormantCacheKey {
    FormantCacheKey {
        clip_id: clip_id.to_string(),
        source_path: source_path.to_path_buf(),
        out_rate,
        source_start_q: quantize_i64_saturating(source_start_sec, 1000.0),
        source_end_q: quantize_i64_saturating(source_end_sec, 1000.0),
        reversed,
        channel_mode,
        preconditioned,
        tiled_wrap,
        enabled: params.enabled,
        target_f1_q: quantize_u32_saturating(params.target_f1_hz, 10.0),
        target_f2_q: quantize_u32_saturating(params.target_f2_hz, 10.0),
        strength_q: quantize_u32_saturating(params.strength, 1000.0),
    }
}

pub fn begin_formant_rebuild_generation(clip_id: &str) -> u64 {
    let mut generations = global_formant_rebuild_generations().lock_or_recover();
    let next = generations
        .get(clip_id)
        .copied()
        .unwrap_or(0)
        .saturating_add(1);
    generations.insert(clip_id.to_string(), next);
    next
}

pub fn is_current_formant_rebuild_generation(clip_id: &str, generation: u64) -> bool {
    let generations = global_formant_rebuild_generations().lock_or_recover();
    generations.get(clip_id).copied().unwrap_or(0) == generation
}

/// Invalidates all formant caches of a clip (for example when the source file is replaced).
pub fn invalidate_formant_cache_for_clip(clip_id: &str) {
    if let Ok(mut cache) = global_formant_cache().lock() {
        cache.invalidate(clip_id);
    }
    // The source formant analysis cache is invalidated too (its key contains clip_id).
    if let Ok(mut cache) = global_formant_analysis_cache().lock() {
        cache.retain(|k, _| k.clip_id != clip_id);
    }
}

// -- Source formant analysis cache (frontend visualization, separate from FormantCache) --

/// Analysis cache key: clip + source file + mtime + consume window (quantized to 1 ms).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct FormantAnalysisKey {
    clip_id: String,
    source_path: PathBuf,
    mtime: Option<u64>,
    window_start_q: i64,
    window_end_q: i64,
}

/// Capacity cap of the analysis cache (entries are tiny; it only prevents unbounded growth).
const FORMANT_ANALYSIS_CACHE_CAP: usize = 256;

fn global_formant_analysis_cache() -> &'static Mutex<
    std::collections::HashMap<
        FormantAnalysisKey,
        crate::formant_morph::analysis::FormantAnalysisSummary,
    >,
> {
    static CACHE: OnceLock<
        Mutex<
            std::collections::HashMap<
                FormantAnalysisKey,
                crate::formant_morph::analysis::FormantAnalysisSummary,
            >,
        >,
    > = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// Gets (or computes) the source formant analysis of a clip: assemble the cache key (clip_id +
/// source path + mtime + consume window quantized to 1 ms); on a miss decode the source audio,
/// slice the consume window (reverse pre-flip, same as the real-time domain), average channels to
/// mono and call `analyze_clip_formants`, the same source as the DSP; write the result to the
/// cache and return it.
pub fn get_or_compute_formant_analysis(
    clip: &crate::state::Clip,
) -> Result<crate::formant_morph::analysis::FormantAnalysisSummary, String> {
    let source_path = clip
        .source_path
        .as_ref()
        .ok_or_else(|| "clip_has_no_source_path".to_string())?;
    let (win_start, win_end) = crate::state::clip_playback_window_sec(clip);
    let key = FormantAnalysisKey {
        clip_id: clip.id.clone(),
        source_path: PathBuf::from(source_path),
        mtime: clip.source_file_mtime,
        window_start_q: (win_start * 1000.0).round() as i64,
        window_end_q: (win_end * 1000.0).round() as i64,
    };

    {
        let cache = global_formant_analysis_cache().lock_or_recover();
        if let Some(hit) = cache.get(&key) {
            return Ok(hit.clone());
        }
    }

    let (in_rate, in_channels, pcm) =
        crate::audio_utils::decode_audio_f32_interleaved(Path::new(source_path))?;
    let ch = (in_channels as usize).max(1);
    let summary = analyze_clip_formants_from_interleaved(
        &pcm,
        ch,
        in_rate,
        win_start,
        win_end,
        clip.reversed,
    )?;

    let mut cache = global_formant_analysis_cache().lock_or_recover();
    if cache.len() >= FORMANT_ANALYSIS_CACHE_CAP {
        // Evict one entry rather than clear: clearing the whole table at capacity would discard
        // all CAP results for the (CAP+1)th clip and periodically zero the hit rate (each is a
        // full decode + LPC). A HashMap has no insertion order, so evicting an arbitrary key keeps
        // it bounded without mass invalidation; which one goes makes no real difference (no
        // access order).
        if let Some(oldest) = cache.keys().next().cloned() {
            cache.remove(&oldest);
        }
    }
    cache.insert(key, summary.clone());
    Ok(summary)
}

/// Computes the source formant analysis of a clip's playback window from **already decoded**
/// interleaved PCM. It is the independent implementation of the slice / reverse pre-flip /
/// channel average steps of [`get_or_compute_formant_analysis`], independent of the decode source
/// (see the design notes). `pcm` is interleaved (`channels` channels); `window_start` /
/// `window_end` are the forward consume window from `clip_playback_window_sec` in seconds; when
/// `reversed` the slice is flipped as a whole, matching the real-time domain.
pub fn analyze_clip_formants_from_interleaved(
    pcm: &[f32],
    channels: usize,
    sample_rate: u32,
    window_start: f64,
    window_end: f64,
    reversed: bool,
) -> Result<crate::formant_morph::analysis::FormantAnalysisSummary, String> {
    let ch = channels.max(1);
    let frames = pcm.len() / ch;
    if sample_rate == 0 || frames < 2 {
        return Err(ErrorCode::SourceAudioTooShort.code().to_string());
    }
    let total_sec = frames as f64 / sample_rate as f64;
    let s0 = window_start.max(0.0).min(total_sec);
    let s1 = window_end.min(total_sec).max(s0);
    let i0 = (s0 * sample_rate as f64).floor() as usize;
    let i1 = ((s1 * sample_rate as f64).ceil() as usize).min(frames);
    if i1 <= i0 + 1 {
        return Err(ErrorCode::SourceSliceTooShort.code().to_string());
    }

    let mut slice = pcm[i0 * ch..i1 * ch].to_vec();
    if reversed {
        crate::mixdown::reverse_interleaved_frames(&mut slice, ch);
    }
    // Channel average -> mono
    let n = slice.len() / ch;
    let mut mono = vec![0.0_f32; n];
    let inv_ch = 1.0 / ch as f32;
    for (frame_idx, slot) in mono.iter_mut().enumerate() {
        let mut sum = 0.0_f32;
        for c in 0..ch {
            sum += slice[frame_idx * ch + c];
        }
        *slot = sum * inv_ch;
    }

    Ok(crate::formant_morph::analysis::analyze_clip_formants(
        &mono,
        sample_rate,
    ))
}

pub fn cancel_formant_rebuild_generation(clip_id: &str) {
    let mut generations = global_formant_rebuild_generations().lock_or_recover();
    let next = generations
        .get(clip_id)
        .copied()
        .unwrap_or(0)
        .saturating_add(1);
    generations.insert(clip_id.to_string(), next);
    formant_debug_log(format!(
        "cancel rebuild generation clip_id={} next={}",
        clip_id, next
    ));
}

pub fn insert_formant_cache_entry(key: FormantCacheKey, entry: FormantCacheEntry) {
    formant_debug_log(format!(
        "cache insert clip_id={} frames={} sr={}",
        key.clip_id, entry.frames, entry.sample_rate
    ));
    let mut cache = global_formant_cache().lock_or_recover();
    cache.insert(key, entry);
}

pub fn compute_formant_cache_entry_for_clip(
    clip: &crate::state::Clip,
    out_rate: u32,
) -> Result<(FormantCacheKey, FormantCacheEntry), String> {
    let params = clip
        .formant_morph
        .as_ref()
        .filter(|params| params.enabled)
        .ok_or_else(|| "formant_morph_disabled".to_string())?;
    let source_path = clip
        .source_path
        .as_ref()
        .ok_or_else(|| "clip_has_no_source_path".to_string())?;

    let (in_rate, in_channels, pcm) =
        crate::audio_utils::decode_audio_f32_interleaved(Path::new(source_path))?;
    let in_channels_usize = in_channels as usize;
    let in_frames = pcm.len() / in_channels_usize;
    if in_frames < 2 {
        return Err(ErrorCode::SourceAudioTooShort.code().to_string());
    }

    let total_sec = crate::mixdown::clip_duration_sec_from_wav(in_rate, in_channels, &pcm)
        .ok_or_else(|| "cannot_determine_clip_duration".to_string())?;
    // Consume-window model (same as the build_snapshot real-time branch and offline rendering):
    // forward win = [ss, ss+len*r); reversed win = [se-len*r, se). The slice clamps to the media;
    // the cache key uses the UNclamped window so it pairs byte for byte with the snapshot lookup
    // key (a stale-window forward clip once had mismatched keys: wasted precompute and
    // flickering state).
    let (raw_win_start_sec, raw_win_end_sec) = crate::state::clip_playback_window_sec(clip);
    let source_start_sec = raw_win_start_sec.max(0.0);
    let source_end_sec = raw_win_end_sec.min(total_sec).max(source_start_sec);

    // Loop (looping source): same as the real-time Formant branch of build_snapshot. The
    // processed object is the full file in natural order (direction comes from the mix stage's
    // anchor wrap, no pre-reverse) and the cache key is [0, file duration]. Non-Loop keeps window
    // slice + pre-reverse (see the design notes for why Loop must be sensed here).
    let loop_mode = clip.loop_enabled;
    let (slice_start_sec, slice_end_sec) = if loop_mode {
        (0.0f64, total_sec)
    } else {
        if source_end_sec - source_start_sec <= 1e-9 {
            return Err(ErrorCode::TrimmedClipTooShort.code().to_string());
        }
        (source_start_sec, source_end_sec)
    };

    let src_i0 = (slice_start_sec * in_rate as f64).floor().max(0.0) as usize;
    let src_i1 =
        ((slice_end_sec * in_rate as f64).ceil().max(src_i0 as f64) as usize).min(in_frames);
    if src_i1 <= src_i0 + 1 {
        return Err(ErrorCode::SourceSliceTooShort.code().to_string());
    }

    let segment = &pcm[(src_i0 * in_channels_usize)..(src_i1 * in_channels_usize)];
    let mut segment =
        crate::mixdown::linear_resample_interleaved(segment, in_channels_usize, in_rate, out_rate);

    if clip.reversed && !loop_mode {
        // Note: not yet converted to stereo here; the channel count is still the source file's.
        crate::mixdown::reverse_interleaved_frames(&mut segment, in_channels_usize);
    }

    let segment = if in_channels == 1 {
        let mut stereo = Vec::with_capacity(segment.len() * 2);
        for sample in segment {
            stereo.push(sample);
            stereo.push(sample);
        }
        stereo
    } else if in_channels >= 2 {
        segment
            .chunks_exact(in_channels_usize)
            .flat_map(|chunk| [chunk[0], chunk[1]])
            .collect()
    } else {
        return Err(ErrorCode::UnsupportedChannelCount.code().to_string());
    };

    let key = make_formant_cache_key(
        &clip.id,
        Path::new(source_path),
        out_rate,
        if loop_mode {
            0.0
        } else {
            raw_win_start_sec.max(0.0)
        },
        if loop_mode {
            // Same source as the snapshot lookup key (prefer clip metadata), so the wav header
            // duration and decoded frame duration cannot split the key at a 1 ms quantization
            // boundary.
            crate::state::clip_source_media_duration_sec(clip).unwrap_or(total_sec)
        } else {
            // Unclamped consume-window end, paired with the snapshot lookup key.
            raw_win_end_sec
        },
        clip.reversed && !loop_mode,
        clip.channel_mode,
        // Real-time domain precompute: the input is raw stereo (not conditioned), as in
        // build_snapshot.
        false,
        false,
        params,
    );
    let processed =
        crate::formant_morph::apply_formant_morph_interleaved(&segment, out_rate, 2, params)?;
    formant_debug_log(format!(
        "rebuild compute clip_id={} enabled={} f1={:.1} f2={:.1} strength={:.3} frames={} diff={:.8}",
        clip.id,
        params.enabled,
        params.target_f1_hz,
        params.target_f2_hz,
        params.strength,
        processed.len() / 2,
        average_abs_diff(&segment, &processed),
    ));
    let entry = FormantCacheEntry {
        frames: processed.len() / 2,
        pcm_stereo: Arc::new(processed),
        sample_rate: out_rate,
    };
    Ok((key, entry))
}

/// Read-only cache query: returns the entry on a hit whose shape matches the caller's declared
/// `(expected_frames, sample_rate)`, otherwise `None`. It lets snapshot rebuilds peek at the
/// cache by known shape and skip materializing the input on a hit (see the design notes).
pub fn get_cached_formant_audio(
    key: &FormantCacheKey,
    expected_frames: usize,
    sample_rate: u32,
) -> Option<FormantCacheEntry> {
    let mut cache = global_formant_cache().lock_or_recover();
    let entry = cache.get(key)?;
    if entry.frames == expected_frames && entry.sample_rate == sample_rate {
        formant_debug_log(format!(
            "cache hit (peek) clip_id={} frames={} sr={}",
            key.clip_id, entry.frames, entry.sample_rate
        ));
        Some(entry.clone())
    } else {
        None
    }
}

pub fn get_or_compute_formant_audio(
    key: FormantCacheKey,
    input_stereo: &[f32],
    sample_rate: u32,
    params: &ClipFormantMorph,
) -> Result<FormantCacheEntry, String> {
    if !params.enabled {
        return Ok(FormantCacheEntry {
            pcm_stereo: Arc::new(input_stereo.to_vec()),
            frames: input_stereo.len() / 2,
            sample_rate,
        });
    }

    {
        let mut cache = global_formant_cache().lock_or_recover();
        if let Some(entry) = cache.get(&key) {
            // Guard: a hit entry's frame count must match the current input. A mismatch means the
            // key misses some content dimension (legacy entry or domain leak): treat it as a miss
            // and recompute, never returning wrong-length audio to the caller.
            if entry.frames == input_stereo.len() / 2 && entry.sample_rate == sample_rate {
                formant_debug_log(format!(
                    "cache hit clip_id={} frames={} sr={}",
                    key.clip_id, entry.frames, entry.sample_rate
                ));
                return Ok(entry.clone());
            }
            formant_debug_log(format!(
                "cache shape-mismatch clip_id={} cached_frames={} input_frames={} → recompute",
                key.clip_id,
                entry.frames,
                input_stereo.len() / 2,
            ));
        }
    }

    let processed = crate::formant_morph::apply_formant_morph_interleaved(
        input_stereo,
        sample_rate,
        2,
        params,
    )?;
    formant_debug_log(format!(
        "cache miss compute clip_id={} enabled={} f1={:.1} f2={:.1} strength={:.3} frames={} diff={:.8}",
        key.clip_id,
        params.enabled,
        params.target_f1_hz,
        params.target_f2_hz,
        params.strength,
        processed.len() / 2,
        average_abs_diff(input_stereo, &processed),
    ));

    {
        let mut cache = global_formant_cache().lock_or_recover();
        if let Some(entry) = cache.get(&key) {
            formant_debug_log(format!(
                "cache hit after background rebuild clip_id={} frames={} sr={}",
                key.clip_id, entry.frames, entry.sample_rate
            ));
            return Ok(entry.clone());
        }
    }

    let entry = FormantCacheEntry {
        frames: processed.len() / 2,
        pcm_stereo: Arc::new(processed),
        sample_rate,
    };
    insert_formant_cache_entry(key, entry.clone());
    Ok(entry)
}

#[cfg(test)]
mod tests;
