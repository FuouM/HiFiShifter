//! Frame-level chunked inference: env knobs, overlap-add assembly and tail alignment.
//!
//! Design notes: docs/backend/hifishifter-kernel/nsf_hifigan_onnx/chunking.md

use super::dsp::{linear_resample_mono, linear_resample_mono_into, midi_to_hz};
use super::mel::{extract_mel_with_shifts, formant_shifts_for_frames, mel_frame_count};
use super::model::{load_into_tls_cache, TLS_SESSION};
use super::prewarm::is_available;
use super::session::SESSION_EPOCH;
use std::sync::{Arc, OnceLock};

// -- chunked-inference environment variable helpers (task 2.5) --

/// `HIFISHIFTER_ONNX_CHUNK_SEC`: max chunk duration (seconds, default 10.0) of the mel-stretch
/// (rate != 1) path only; it chunks in the PCM domain
/// ([`crate::renderer::hifigan::HiFiGanRenderer::render_mel_stretch_with_formant`]). The main
/// path (rate = 1) uses the mel-frame-domain [`chunk_max_frames`] and is unrelated.
pub fn env_chunk_sec() -> f64 {
    crate::env_config::onnx_chunk_sec().unwrap_or(10.0)
}

/// `HIFISHIFTER_ONNX_OVERLAP_SEC`: neighbor-chunk overlap (seconds, default 0.1) of the
/// mel-stretch path only, like [`env_chunk_sec`]. The main path uses
/// `HIFISHIFTER_ONNX_OVERLAP_FRAMES` (see [`chunk_overlap_frames`]).
pub fn env_overlap_sec() -> f64 {
    crate::env_config::onnx_overlap_sec().unwrap_or(0.1)
}

// -- frame-level chunking constants --

/// Default max mel frames per chunk: 512 frames (about 5.9 s @ hop=512, sr=44100). Measured
/// sweet spot between cold render and re-render after an edit; the size changes the output
/// (pipeline version bumped) and applies to HiFiGAN only, not HNSEP (see docs page).
/// Override with `HIFISHIFTER_ONNX_CHUNK_FRAMES`.
pub(super) const CHUNK_MAX_FRAMES_DEFAULT: usize = 512;
/// The neural batch has a fixed bound; the whole mel is still computed at once, so total memory
/// is not constant.
pub(super) const CHUNK_BATCH_MAX: usize = 4;

static CHUNK_MAX_FRAMES_OVERRIDE: OnceLock<usize> = OnceLock::new();

/// Max mel frames per chunk, overridable by `HIFISHIFTER_ONNX_CHUNK_FRAMES`; see
/// [`CHUNK_MAX_FRAMES_DEFAULT`] for the trade-off.
pub(super) fn chunk_max_frames() -> usize {
    *CHUNK_MAX_FRAMES_OVERRIDE
        .get_or_init(|| crate::env_config::onnx_chunk_frames().unwrap_or(CHUNK_MAX_FRAMES_DEFAULT))
}

/// Default mel frames of neighbor-chunk overlap (about 0.37 s @ hop=512, sr=44100). The overlap
/// buries the phase/transient discontinuity at chunk seams in a cross-fade (see docs page).
/// Override with `HIFISHIFTER_ONNX_OVERLAP_FRAMES`; 0 restores the old hard concatenation.
const CHUNK_OVERLAP_FRAMES_DEFAULT: usize = 32;

static CHUNK_OVERLAP_FRAMES_OVERRIDE: OnceLock<usize> = OnceLock::new();

/// Mel frames of neighbor-chunk overlap, overridable by `HIFISHIFTER_ONNX_OVERLAP_FRAMES`.
pub(super) fn chunk_overlap_frames() -> usize {
    *CHUNK_OVERLAP_FRAMES_OVERRIDE.get_or_init(|| {
        crate::env_config::onnx_overlap_frames().unwrap_or(CHUNK_OVERLAP_FRAMES_DEFAULT)
    })
}

/// Converts the mel frame interval `[mel_lo, mel_hi)` to an absolute time window (seconds).
/// `mel_frame * hop / model_sr` is the model-domain timeline; callers multiply by their output
/// rate, so model-domain sample counts are never added to output-domain frame numbers.
pub(super) fn chunk_time_span(
    start_sec: f64,
    hop_sec: f64,
    mel_lo: usize,
    mel_hi: usize,
) -> (f64, f64) {
    (
        start_sec + mel_lo as f64 * hop_sec,
        start_sec + mel_hi as f64 * hop_sec,
    )
}

/// Accumulates a chunk's raw waveform into the output with a window (no overwrite). The window
/// is a trapezoid: the first `overlap*hop` samples fade in (not for the first chunk), the last
/// fade out (not for the last chunk), constant 1 in between. Neighbor weights are strictly
/// complementary (see [`crate::seam::chunk_window`]), so normalization rebuilds the seam exactly.
fn accumulate_chunk(
    out: &mut [f32],
    wsum: &mut [f32],
    win: &mut Vec<f32>,
    lo: usize,
    hi: usize,
    frames: usize,
    overlap: usize,
    hop: usize,
    wf: &[f32],
) {
    let core_len = (hi - lo) * hop;
    let ramp = overlap * hop;
    let fade_in = if lo == 0 { 0 } else { ramp };
    let fade_out = if hi >= frames { 0 } else { ramp };
    crate::seam::chunk_window(
        core_len,
        fade_in,
        fade_out,
        crate::seam::FadeShape::EqualPower,
        win,
    );
    crate::seam::overlap_add(out, wsum, lo * hop, wf, win);
}

/// Assembles chunks into the output right after a fixed number of them were looked up in the
/// cache / inferred, never holding input and output copies of all chunks at once. A corrupt
/// cache entry is a miss and is recomputed; new inference output must be complete and finite,
/// and a failure never writes a success cache entry.
///
/// Chunks advance by `step = chunk_frames - overlap_frames` and neighbors overlap by
/// `overlap_frames`; each is accumulated with the [`accumulate_chunk`] window and normalized by
/// the weight sum. `overlap_frames == 0` equals the old direct overwrite sample for sample. The
/// cache holds raw (unwindowed) chunk output, so the cross-fade is decoupled from the cache
/// (`cache_identity()` still mixes in the overlap length). The assembler only reads the
/// waveforms, hence `Arc<Vec<f32>>`: a cache hit is zero-copy.
pub(super) fn assemble_bounded_chunks(
    frames: usize,
    hop: usize,
    chunk_frames: usize,
    overlap_frames: usize,
    batch_max: usize,
    mut get: impl FnMut(usize, usize) -> Option<Arc<Vec<f32>>>,
    mut infer: impl FnMut(&[(usize, usize)]) -> Result<Vec<Vec<f32>>, String>,
    mut put: impl FnMut(usize, usize, Arc<Vec<f32>>),
) -> Result<Vec<f32>, String> {
    if hop == 0 || chunk_frames == 0 || batch_max == 0 {
        return Err("invalid HiFiGAN chunk geometry".into());
    }
    // The overlap must be strictly smaller than the chunk length, or the step is 0 -> endless loop.
    let overlap = overlap_frames.min(chunk_frames - 1);
    let step = (chunk_frames - overlap).max(1);

    let samples = frames
        .checked_mul(hop)
        .ok_or("HiFiGAN output length overflow")?;
    let mut out = vec![0_f32; samples];
    let mut wsum = vec![0_f32; samples];
    let mut win: Vec<f32> = Vec::with_capacity(chunk_frames * hop);
    let mut offset = 0;
    let mut completed = 0;
    let total = frames.div_ceil(step);
    while offset < frames {
        let mut missing = Vec::with_capacity(batch_max);
        for _ in 0..batch_max {
            if offset >= frames {
                break;
            }
            let end = offset.saturating_add(chunk_frames).min(frames);
            let expected = (end - offset) * hop;
            // `as_slice` auto-derefs through Arc -> Vec to the slice; unambiguous.
            if let Some(cached) = get(offset, end).filter(|wf| {
                wf.as_slice().len() == expected && wf.as_slice().iter().all(|v| v.is_finite())
            }) {
                accumulate_chunk(
                    &mut out,
                    &mut wsum,
                    &mut win,
                    offset,
                    end,
                    frames,
                    overlap,
                    hop,
                    cached.as_slice(),
                );
                completed += 1;
            } else {
                missing.push((offset, end));
            }
            offset += step;
        }
        if !missing.is_empty() {
            let outputs = infer(&missing)?;
            if outputs.len() != missing.len() {
                return Err("HiFiGAN batch output count mismatch".into());
            }
            // Validate the whole batch before writing the cache; never publish half of a failed
            // batch.
            if outputs.iter().zip(&missing).any(|(wf, (start, end))| {
                wf.len() != (end - start) * hop || wf.iter().any(|v| !v.is_finite())
            }) {
                return Err("invalid HiFiGAN chunk output".into());
            }
            for ((start, end), wf) in missing.into_iter().zip(outputs) {
                accumulate_chunk(
                    &mut out, &mut wsum, &mut win, start, end, frames, overlap, hop, &wf,
                );
                put(start, end, Arc::new(wf));
                completed += 1;
            }
        }
        // Chunk progress is reported within this unit (true stereo: one channel); only the caller
        // knows the fan-out, and folding to clip progress is `ClipUnitGuard`'s job (see the
        // `renderer::progress` header).
        crate::renderer::progress::report_unit_progress_current(
            completed as f64 / total.max(1) as f64,
        );
    }
    // Normalize by the weight sum. The core regions cover everything without holes (`step <=
    // chunk_frames`), so `wsum` is about 1 except at the unpaired ends; this also absorbs
    // floating-point error.
    crate::seam::normalize_by_wsum(&mut out, &wsum);
    Ok(out)
}

// -- frame-level chunked inference --

/// Optimized chunked inference for long audio: the full mel is extracted once, chunks are
/// inferred by frame slices and assembled in frame order with overlap and an equal-power
/// cross-fade (see [`assemble_bounded_chunks`] and [`accumulate_chunk`]); a chunk-level cache
/// callback re-renders only dirty chunks.
///
/// `chunk_cache_get(mel_start, mel_end, chunk_start_sec, chunk_end_sec)` returns the cached
/// mono PCM on a hit; `chunk_cache_put(...)` stores a waveform. The cache holds raw chunk
/// output and shares it through `Arc`. Frame indices are 0-based mel frames relative to the
/// start of `mono_pcm`. The time window is passed to callbacks in seconds on purpose: mel
/// frames are model-domain (hop/model_sr) while caller keys use output-rate frames, so a caller
/// converting `mel_start * 512` itself would misalign by `sr/44100` at non-44.1k rates (a real
/// bug). Details: docs page.
pub fn infer_pitch_edit_chunked_optimized(
    mono_pcm: &[f32],
    sample_rate: u32,
    start_sec: f64,
    midi_at_time: impl Fn(f64) -> f64 + Clone,
    formant_shift_at_time: impl Fn(f64) -> f32 + Clone,
    chunk_cache_get: &dyn Fn(usize, usize, f64, f64) -> Option<Arc<Vec<f32>>>,
    chunk_cache_put: &dyn Fn(usize, usize, f64, f64, Arc<Vec<f32>>),
) -> Result<Vec<f32>, String> {
    if mono_pcm.is_empty() {
        return Ok(vec![]);
    }
    // Non-blocking availability check: the real session build happens via TLS_SESSION below, on
    // demand on the calling thread, never synchronously on UI/command/snapshot paths.
    if !is_available() {
        return Err("nsf_hifigan: model unavailable".to_string());
    }

    TLS_SESSION.with(|cell| {
        let mut opt = cell.borrow_mut();

        let current_epoch = SESSION_EPOCH.load(std::sync::atomic::Ordering::SeqCst);
        if let Some(Ok(ref sess)) = *opt {
            if sess.epoch != current_epoch {
                *opt = None;
            }
        }

        if opt.is_none() {
            load_into_tls_cache(&mut opt)?;
        }
        let sess = opt
            .as_mut()
            .expect("TLS_SESSION just initialized")
            .as_mut()
            .map_err(|e| e.clone())?;

        let model_sr = sess.cfg.sampling_rate;
        let hop = sess.cfg.hop_size;

        // 1. Resample to the model rate and extract the full mel. Formant (gender) acts at mel
        // extraction (scaled analysis window), so compute the frame count first, sample the
        // per-frame keyShift, then extract; the frame count does not depend on keyShift.
        let mel_full = {
            let mut resample_buf = std::mem::take(&mut sess.audio_resample_buf);
            let model_audio: &[f32] = if sample_rate == model_sr {
                mono_pcm
            } else {
                linear_resample_mono_into(mono_pcm, sample_rate, model_sr, &mut resample_buf);
                &resample_buf
            };

            let frame_count = mel_frame_count(model_audio.len(), hop);
            let hop_sec = (hop as f64) / (model_sr.max(1) as f64);
            let shifts =
                formant_shifts_for_frames(&formant_shift_at_time, start_sec, hop_sec, frame_count);
            let mel = extract_mel_with_shifts(sess, model_audio, &shifts);
            sess.audio_resample_buf = resample_buf;
            mel
        }?;

        let t = mel_full.len() / sess.cfg.num_mels;
        if t == 0 {
            return Ok(vec![0.0; mono_pcm.len()]);
        }

        // 2. Build F0.
        let hop_sec = (hop as f64) / (model_sr.max(1) as f64);
        let f0_full: Vec<f32> = (0..t)
            .map(|i| {
                let abs_t = start_sec + (i as f64) * hop_sec;
                midi_to_hz(midi_at_time(abs_t))
            })
            .collect();

        // 3. Formant shift already took effect at mel extraction in step 1
        // (mel_from_audio_shifted).

        // 4. At most four chunks per batch; keep the existing mel grid / tail chunk length and do
        // not zero-pad across different lengths (that would change model semantics). Output length
        // = real reconstructed length (t*hop); tail alignment (with ramp) is done in step 5, since
        // initializing to the input length here would pre-create a content/zero gap.
        let out = assemble_bounded_chunks(
            t,
            hop,
            chunk_max_frames(),
            chunk_overlap_frames(),
            CHUNK_BATCH_MAX,
            |fi, end| {
                let (c0, c1) = chunk_time_span(start_sec, hop_sec, fi, end);
                chunk_cache_get(fi, end, c0, c1)
            },
            |ranges| {
                let batch_items: Vec<(Vec<f32>, Vec<f32>, usize)> = ranges
                    .iter()
                    .map(|&(fi, chunk_end)| {
                        let chunk_t = chunk_end - fi;
                        let mut mel_seg = vec![0.0f32; sess.cfg.num_mels * chunk_t];
                        for m in 0..sess.cfg.num_mels {
                            let src = &mel_full[m * t + fi..m * t + chunk_end];
                            let dst = &mut mel_seg[m * chunk_t..(m + 1) * chunk_t];
                            dst.copy_from_slice(src);
                        }
                        let f0_seg = f0_full[fi..chunk_end].to_vec();
                        (mel_seg, f0_seg, chunk_t)
                    })
                    .collect();
                let began = std::time::Instant::now();
                let results = sess.run_model_batch(&batch_items)?;
                debug_eprintln!(
                    "[nsf_hifigan] bounded_batch={}ms chunks={}",
                    began.elapsed().as_millis(),
                    results.len()
                );
                Ok(results)
            },
            |fi, end, wf| {
                let (c0, c1) = chunk_time_span(start_sec, hop_sec, fi, end);
                chunk_cache_put(fi, end, c0, c1, wf)
            },
        )?;

        // 5. Resample back to the original rate.
        let mut out = if model_sr == sample_rate {
            out
        } else {
            linear_resample_mono(&out, model_sr, sample_rate)
        };

        // Align to the input length. The mel tail-window loss (content shorter than one hop has no
        // frame) leaves 1-2 model hops less than the input; a bare resize would leave a one-frame
        // hard cut at the content/zero boundary (a tail click while the fade gain is still near 1,
        // same root cause as the mel stretch path). Fix: a ~2-hop linear tail ramp to 0.
        let target = mono_pcm.len();
        let ramp_samples = tail_ramp_samples(hop, model_sr, sample_rate);
        smooth_tail_then_align(&mut out, target, ramp_samples);

        Ok(out)
    })
}

/// Twice the model hop at the target rate: length of the linear tail ramp of the reconstructed
/// content (covers the mel tail-window loss + frame rounding).
pub(super) fn tail_ramp_samples(hop: usize, model_sr: u32, out_sr: u32) -> usize {
    let hop_out = (hop as u64)
        .saturating_mul(out_sr.max(1) as u64)
        .div_ceil(model_sr.max(1) as u64) as usize;
    hop_out.saturating_mul(2)
}

/// Aligns the output length to `target_len` with a linear ramp (about 0 at the boundary) at the
/// content/zero-or-truncate boundary, avoiding a hard cut while the fade gain is still large.
pub(super) fn smooth_tail_then_align(out: &mut Vec<f32>, target_len: usize, ramp: usize) {
    if out.len() > target_len {
        // Before truncating: ramp [target-ramp, target) linearly to ~0 so the cut lands inside it.
        let start = target_len.saturating_sub(ramp);
        let n = target_len.saturating_sub(start);
        if n >= 2 {
            for i in start..target_len {
                let k = (target_len - i) as f32 / n as f32;
                out[i] *= k;
            }
        }
        out.truncate(target_len);
    } else if out.len() < target_len {
        // Before zero-padding: ramp [len-ramp, len) to ~0 so the padding starts at ~0.
        let start = out.len().saturating_sub(ramp);
        let n = out.len().saturating_sub(start);
        if n >= 2 {
            for i in start..out.len() {
                let k = (out.len() - i) as f32 / n as f32;
                out[i] *= k;
            }
        }
        out.resize(target_len, 0.0);
    }
}
