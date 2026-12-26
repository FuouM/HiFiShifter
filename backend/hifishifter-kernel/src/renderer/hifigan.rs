//! Renderer implementation based on NSF-HiFiGAN ONNX.
//!
//! F0 comes from `clip_midi` (analysed source MIDI) and `pitch_edit` (user target, 0 = no edit),
//! shared with [`WorldRenderer`]; an empty `clip_midi` skips inference and returns the raw PCM.
//! Long audio uses its own chunk cache, invalidated by `param_hash` comparison.
//!
//! Design notes: docs/backend/hifishifter-kernel/renderer/hifigan.md

use super::traits::{RenderContext, Renderer, RendererCapabilities};
use super::utils::{clip_midi_at_time, edit_midi_at_time_or_none};
use crate::state::SynthPipelineKind;
use crate::sync::MutexExt;
use std::sync::{Arc, Mutex, OnceLock};

pub struct ChunkCacheEntry {
    pub param_hash: u64,
    /// `Arc` so a cache hit shares the waveform with the assembler instead of copying it.
    pub waveform: Arc<Vec<f32>>,
}

/// Chunk cache key: `(clip_id, channel index, mel frame of the chunk start)`. The channel index
/// is required: true stereo feeds the same clip twice (`channel_index` 0/1) and the parameter hash
/// includes it; see the design notes page.
type Key = (String, u16, usize);

const CHUNK_CACHE_BYTES: usize = 128 * 1024 * 1024;
pub struct ChunkCache {
    entries: lru::LruCache<Key, ChunkCacheEntry>,
    bytes: usize,
    max_bytes: usize,
}
impl ChunkCache {
    fn new(max_bytes: usize) -> Self {
        Self {
            entries: lru::LruCache::unbounded(),
            bytes: 0,
            max_bytes,
        }
    }
    fn len(&self) -> usize {
        self.entries.len()
    }
    fn values(&self) -> impl Iterator<Item = &ChunkCacheEntry> {
        self.entries.iter().map(|(_, entry)| entry)
    }
    fn keys(&self) -> impl Iterator<Item = &Key> {
        self.entries.iter().map(|(key, _)| key)
    }
    fn get(&mut self, key: &Key) -> Option<&ChunkCacheEntry> {
        self.entries.get(key)
    }
    fn remove(&mut self, key: &Key) {
        if let Some(old) = self.entries.pop(key) {
            self.bytes -= old.waveform.len() * 4;
        }
    }
    /// Byte eviction only releases cache ownership; already-taken `Arc` clones and the current
    /// ready snapshot are unaffected.
    fn insert(&mut self, key: Key, entry: ChunkCacheEntry) {
        let bytes = entry.waveform.len().saturating_mul(4);
        if bytes > self.max_bytes || entry.waveform.is_empty() {
            return;
        }
        self.remove(&key);
        while self.bytes.saturating_add(bytes) > self.max_bytes {
            let Some((_, old)) = self.entries.pop_lru() else {
                break;
            };
            self.bytes -= old.waveform.len() * 4;
        }
        self.entries.put(key, entry);
        self.bytes += bytes;
    }
    fn clear(&mut self) {
        self.entries.clear();
        self.bytes = 0;
    }
}
static CHUNK_CACHE: OnceLock<Mutex<ChunkCache>> = OnceLock::new();

/// Influence radius (seconds) of curve edits on audio outside the chunk. The chunk hash window
/// is widened by this much: the mel window affects about +-23 ms and tension (STFT/ISTFT plus 20
/// ms Rd smoothing) about +-60..90 ms; 0.1 s covers both with margin.
const CURVE_INFLUENCE_MARGIN_SEC: f64 = 0.1;

pub fn global_chunk_cache_ref() -> &'static Mutex<ChunkCache> {
    CHUNK_CACHE.get_or_init(|| Mutex::new(ChunkCache::new(CHUNK_CACHE_BYTES)))
}

/// Clears the whole chunk inference cache (bounded by a 128 MiB byte LRU anyway).
pub fn clear_chunk_cache() {
    if let Ok(mut cache) = global_chunk_cache_ref().lock() {
        let dropped = cache.len();
        let bytes: u64 = cache
            .values()
            .map(|e| (e.waveform.len() as u64).saturating_mul(std::mem::size_of::<f32>() as u64))
            .sum();
        cache.clear();
        if dropped > 0 {
            log::warn!(
                "[hifigan:cache] cleared {} chunk(s), ~{} bytes",
                dropped,
                bytes
            );
        }
    }
}

/// Invalidates all chunk inference caches of a clip_id (call when the source file is replaced).
pub fn invalidate_chunk_cache_for_clip(clip_id: &str) {
    if let Ok(mut cache) = global_chunk_cache_ref().lock() {
        let keys: Vec<Key> = cache
            .keys()
            .filter(|(id, _, _)| id == clip_id)
            .cloned()
            .collect();
        for k in &keys {
            cache.remove(k);
        }
        if !keys.is_empty() {
            log::warn!(
                "[hifigan:cache] invalidated {} chunk(s) for clip_id={}",
                keys.len(),
                clip_id
            );
        }
    }
}

fn debug_enabled() -> bool {
    crate::log_policy::probes_enabled()
}

fn chunk_debug(msg: &str) {
    // TRACE, not WARN: every chunk HIT / MISS / STALE is normal cache behaviour; failure paths
    // log their own warn/error.
    if debug_enabled() {
        log::trace!("[hifigan-chunk] {msg}");
    }
}

pub struct HiFiGanRenderer;

impl Renderer for HiFiGanRenderer {
    fn id(&self) -> &str {
        "nsf_hifigan_onnx"
    }

    fn display_name(&self) -> &str {
        "NSF-HiFiGAN (ONNX)"
    }

    fn kind(&self) -> SynthPipelineKind {
        SynthPipelineKind::NsfHifiganOnnx
    }

    fn is_available(&self) -> bool {
        crate::nsf_hifigan_onnx::is_available()
    }

    fn render(&self, ctx: &RenderContext<'_>) -> Result<Vec<f32>, String> {
        self.render_with_formant(ctx, None, None)
    }

    fn capabilities(&self) -> RendererCapabilities {
        RendererCapabilities {
            supports_realtime: false,
            prefers_prerender: true,
            max_pitch_shift_semitones: 24.0,
        }
    }
}

impl HiFiGanRenderer {
    /// Internal render method with a formant-shift curve.
    ///
    /// `formant_shift_curve`: cents, `None` or empty = no shift; sampled by `frame_period_ms`,
    /// `curve[0]` = absolute time 0.
    ///
    /// `tension_curve`: tension (%). Not applied here (the caller already applied it to the
    /// waveform before mel analysis, see `chain.rs::apply_rd_tension`); it is passed only so it
    /// takes part in the chunk hash, sliced per chunk by `compute_param_hash`.
    pub fn render_with_formant(
        &self,
        ctx: &RenderContext<'_>,
        formant_shift_curve: Option<&[f32]>,
        tension_curve: Option<&[f32]>,
    ) -> Result<Vec<f32>, String> {
        self.render_with_formant_with_growl(ctx, formant_shift_curve, tension_curve, None)
    }

    /// Same as [`Self::render_with_formant`], additionally putting the `hifigan_growl` curve into
    /// the chunk hash. Growl is already applied to the waveform (`chain.rs::apply_growl`) and is
    /// not applied again; the curve only lets the chunk cache notice changes.
    pub fn render_with_formant_with_growl(
        &self,
        ctx: &RenderContext<'_>,
        formant_shift_curve: Option<&[f32]>,
        tension_curve: Option<&[f32]>,
        growl_curve: Option<&[f32]>,
    ) -> Result<Vec<f32>, String> {
        let fp = ctx.frame_period_ms;
        let clip_start = ctx.clip_start_sec;
        let pitch_edit = ctx.pitch_edit;
        let clip_midi = ctx.clip_midi;

        debug_eprintln!(
            "[hifigan] render_with_formant: clip_id={} samples={} seg=[{:.3},{:.3})",
            ctx.clip_id,
            ctx.mono_pcm.len(),
            ctx.seg_start_sec,
            ctx.seg_end_sec
        );

        // Unusable source F0 (empty, or non-empty but all 0): skip and return the raw PCM, as the
        // WORLD chain does. Not just `is_empty`: see `pitch_curve_is_renderable`.
        if !crate::renderer::pitch_curve_is_renderable(clip_midi) {
            if crate::log_policy::probes_enabled() {
                log::warn!(
                    "HiFiGanRenderer::render: clip_midi is not renderable (len={}, analysis \
                     missing or all-zero), skipping inference and returning original PCM",
                    clip_midi.len()
                );
            }
            return Ok(ctx.mono_pcm.to_vec());
        }

        let sr = ctx.sample_rate;
        let renderer_identity = format!(
            "{}:{}",
            self.id(),
            crate::nsf_hifigan_onnx::cache_identity()?
        );
        let seg_start_frame = (ctx.seg_start_sec * sr as f64).round().max(0.0) as u64;
        // Reference pitch_edit from the context directly (no to_vec()). `pitch_orig` must be
        // `clip_midi`: `midi_fn` falls back to it where `pitch_edit` has no edit, so it really
        // feeds the vocoder and must be part of the cache key (re-running pitch analysis).
        let curves_snapshot = crate::pitch_editing::PitchCurvesSnapshot {
            frame_period_ms: fp,
            pitch_orig: ctx.clip_midi,
            pitch_edit,
        };

        // Tuple array instead of a cloned HashMap. The tension curve is included: the chunk hash
        // must know it, or a tension edit would hit stale chunks (see the function docs).
        let mut extra_curves: Vec<(&str, &[f32])> = Vec::with_capacity(3);
        if let Some(c) = formant_shift_curve {
            extra_curves.push(("formant_shift_cents", c));
        }
        if let Some(c) = tension_curve {
            extra_curves.push(("hifigan_tension", c));
        }
        if let Some(c) = growl_curve {
            extra_curves.push(("hifigan_growl", c));
        }

        // `curves_snapshot.pitch_orig` is clip-local (index 0 = clip start, see
        // `build_clip_input_pitch_curve`) while the hash window is absolute seconds: declare the
        // curve origin so slices align with `clip_midi_at_time`.
        let pitch_orig_origin_sec = ctx.clip_start_sec;

        // The midi_at_time callback combines clip_midi_at_time + edit_midi_at_time_or_none, the
        // same F0 lookup semantics as WorldRenderer. Caching is by chunk (`chunk_hash`) below.

        let fp_local = fp.max(0.1);

        // Formant out-of-range semantics is FallToDefault (=0): interpolating further would mix in
        // the last value and frac, giving a 0..last sawtooth after the last parameter point.
        let formant_shift_fn = move |abs_time_sec: f64| -> f32 {
            let Some(curve) = formant_shift_curve else {
                return 0.0;
            };
            super::utils::sample_curve_linear_beyond(
                curve,
                abs_time_sec,
                fp_local,
                super::utils::BeyondEnd::FallToDefault,
            )
            .unwrap_or(0.0)
        };

        let midi_fn = move |abs_time_sec| {
            let orig = clip_midi_at_time(fp, clip_start, clip_midi, abs_time_sec);
            if !(orig.is_finite() && orig > 0.0) {
                return 0.0;
            }
            let target = match edit_midi_at_time_or_none(fp, pitch_edit, abs_time_sec) {
                Some(v) => v,
                None => orig,
            };
            if target.is_finite() && target > 0.0 {
                target
            } else {
                0.0
            }
        };

        let clip_id = ctx.clip_id.to_string();

        let seg_start = seg_start_frame;

        // Chunk hash window: the callback gives absolute seconds computed in the model domain;
        // only do `seconds x output sample rate` here. Do not recompute from `mel_start * 512`
        // (model-domain samples vs output-domain frames only agree at 44100; see the vocoder's
        // `chunk_time_span`).
        //
        // Also widen by `CURVE_INFLUENCE_MARGIN_SEC`: chunk audio depends on curves outside it.
        let chunk_hash = |c0: f64, c1: f64| -> u64 {
            let lo = (c0 - CURVE_INFLUENCE_MARGIN_SEC).max(0.0);
            let hi = c1 + CURVE_INFLUENCE_MARGIN_SEC;
            let start_frame = (lo * sr as f64) as u64;
            // +1 covers the right end of `sample_curve_at`'s linear interpolation (i0 / i0+1).
            let end_frame = (hi * sr as f64).ceil() as u64 + 1;
            crate::synth_clip_cache::compute_param_hash(
                ctx.clip_id,
                start_frame,
                end_frame,
                sr,
                ctx.channel_index,
                &renderer_identity,
                &curves_snapshot,
                pitch_orig_origin_sec,
                extra_curves.iter().map(|(k, v)| (*k, *v)),
                ctx.extra_params,
            )
        };
        // Check debug_enabled first (as the per-chunk sites below): skip the format! cost when off.
        if debug_enabled() {
            chunk_debug(&format!(
                "chunked_opt path: clip={} samples={} seg_start_frame={}",
                clip_id,
                ctx.mono_pcm.len(),
                seg_start
            ));
        }

        let result = crate::nsf_hifigan_onnx::infer_pitch_edit_chunked_optimized(
            ctx.mono_pcm,
            sr,
            ctx.seg_start_sec,
            midi_fn,
            formant_shift_fn,
            &|mel_start: usize, mel_end: usize, c0: f64, c1: f64| -> Option<Arc<Vec<f32>>> {
                // Parameter hash (no waveform fingerprint); the tension curve is sliced to this
                // chunk's range, so only chunks intersecting the edit are invalidated (see the
                // design notes page).
                let hash = chunk_hash(c0, c1);
                let cache_key = (clip_id.clone(), ctx.channel_index, mel_start);

                let mut cache = global_chunk_cache_ref().lock_or_recover();
                match cache.get(&cache_key) {
                    Some(entry) if entry.param_hash == hash => {
                        if debug_enabled() {
                            chunk_debug(&format!(
                                "  chunk [{mel_start}..{mel_end}) ch={} HIT (hash={hash:016x})",
                                ctx.channel_index,
                            ));
                        }
                        Some(Arc::clone(&entry.waveform))
                    }
                    Some(entry) => {
                        if debug_enabled() {
                            chunk_debug(&format!(
                                "  chunk [{mel_start}..{mel_end}) ch={} STALE (cached={:016x} current={hash:016x})",
                                ctx.channel_index,
                                entry.param_hash,
                            ));
                        }
                        cache.remove(&cache_key);
                        None
                    }
                    None => {
                        if debug_enabled() {
                            chunk_debug(&format!(
                                "  chunk [{mel_start}..{mel_end}) ch={} MISS",
                                ctx.channel_index,
                            ));
                        }
                        None
                    }
                }
            },
            &|mel_start: usize, mel_end: usize, c0: f64, c1: f64, wf: Arc<Vec<f32>>| {
                if !crate::host_inference::complete() {
                    return;
                }
                let hash = chunk_hash(c0, c1);
                let cache_key = (clip_id.clone(), ctx.channel_index, mel_start);

                if debug_enabled() {
                    chunk_debug(&format!(
                        "  chunk [{mel_start}..{mel_end}) ch={} PUT (hash={hash:016x} samples={})",
                        ctx.channel_index,
                        wf.len(),
                    ));
                }

                let mut cache = global_chunk_cache_ref().lock_or_recover();
                cache.insert(
                    cache_key,
                    ChunkCacheEntry {
                        param_hash: hash,
                        waveform: wf,
                    },
                );
            },
        )?;
        Ok(result)
    }

    pub fn render_mel_stretch_with_formant(
        &self,
        ctx: &RenderContext<'_>,
        playback_rate: f64,
        formant_shift_curve: Option<&[f32]>,
    ) -> Result<Vec<f32>, String> {
        let fp = ctx.frame_period_ms;
        let clip_start = ctx.clip_start_sec;
        let pitch_edit = ctx.pitch_edit;
        let clip_midi = ctx.clip_midi;

        debug_eprintln!(
            "[hifigan] render_mel_stretch: clip_id={} samples={} rate={:.3}",
            ctx.clip_id,
            ctx.mono_pcm.len(),
            playback_rate
        );

        // Same criterion as `render_with_formant`: unusable source F0 (empty or all 0) is not
        // inferred. `chain` already reroutes that case to external stretching; this is a guard.
        if !crate::renderer::pitch_curve_is_renderable(clip_midi) {
            return Ok(ctx.mono_pcm.to_vec());
        }

        let chunk_sec = crate::nsf_hifigan_onnx::env_chunk_sec();
        let overlap_sec = crate::nsf_hifigan_onnx::env_overlap_sec();
        let fp_local = fp.max(0.1);

        // Formant out-of-range semantics is FallToDefault (=0): interpolating further would mix in
        // the last value and frac, giving a 0..last sawtooth after the last parameter point.
        let formant_shift_fn = move |abs_time_sec: f64| -> f32 {
            let Some(curve) = formant_shift_curve else {
                return 0.0;
            };
            super::utils::sample_curve_linear_beyond(
                curve,
                abs_time_sec,
                fp_local,
                super::utils::BeyondEnd::FallToDefault,
            )
            .unwrap_or(0.0)
        };

        crate::nsf_hifigan_onnx::infer_pitch_edit_chunked_mel_stretch(
            ctx.mono_pcm,
            ctx.sample_rate,
            playback_rate.max(1e-6),
            ctx.seg_start_sec,
            move |abs_time_sec| {
                let orig = clip_midi_at_time(fp, clip_start, clip_midi, abs_time_sec);
                if !(orig.is_finite() && orig > 0.0) {
                    return 0.0;
                }
                let target = match edit_midi_at_time_or_none(fp, pitch_edit, abs_time_sec) {
                    Some(v) => v,
                    None => orig,
                };
                if target.is_finite() && target > 0.0 {
                    target
                } else {
                    0.0
                }
            },
            formant_shift_fn,
            chunk_sec,
            overlap_sec,
        )
    }
}

#[cfg(test)]
mod tests;
