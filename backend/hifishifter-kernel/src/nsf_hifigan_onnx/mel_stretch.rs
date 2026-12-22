//! Mel-domain time-stretch inference and its PCM-domain chunking.

use super::chunking::{chunk_overlap_frames, smooth_tail_then_align, tail_ramp_samples};
use super::dsp::{linear_resample_mono, linear_resample_mono_into, midi_to_hz};
use super::mel::{extract_mel_with_shifts, formant_shifts_for_frames, mel_frame_count};
use super::model::{load_into_tls_cache, NsfHifiganOnnx, TLS_SESSION};
use super::prewarm::is_available;
use super::session::SESSION_EPOCH;

// -- mel time-axis linear interpolation + HiFiGAN inference (mel stretch scheme) --

/// Linear interpolation of a mel matrix along time. Input `mel` is row-major `[n_mels * t_in]`
/// (n_mels rows, t_in columns); output is row-major `[n_mels * t_out]`; a copy of the input when
/// `t_in == t_out`.
fn interpolate_mel_time(mel: &[f32], n_mels: usize, t_in: usize, t_out: usize) -> Vec<f32> {
    if t_in == t_out {
        return mel.to_vec();
    }
    if t_in == 0 || t_out == 0 {
        return vec![0.0f32; n_mels * t_out];
    }

    let mut out = Vec::with_capacity(n_mels * t_out);
    let scale = if t_out <= 1 {
        0.0
    } else {
        (t_in as f64 - 1.0) / (t_out as f64 - 1.0)
    };

    for m in 0..n_mels {
        let src_row = m * t_in;
        for j in 0..t_out {
            let t_src = (j as f64) * scale;
            let i0 = t_src.floor() as usize;
            let i1 = (i0 + 1).min(t_in - 1);
            let frac = (t_src - i0 as f64) as f32;
            let a = mel[src_row + i0];
            let b = mel[src_row + i1];
            out.push(a + (b - a) * frac);
        }
    }
    out
}

impl NsfHifiganOnnx {
    /// Extracts mel from raw PCM, interpolates it along time to the target length, builds F0 and
    /// infers the waveform; time stretching happens in the mel domain, so the PCM needs no prior
    /// stretch.
    ///
    /// - `audio_mono`: raw PCM at the source rate (unstretched)
    /// - `sample_rate`: PCM sample rate
    /// - `playback_rate`: > 1.0 faster/shorter, < 1.0 slower/longer
    /// - `start_sec`: start second of this segment on the timeline (stretched coordinates)
    /// - `midi_at_time`: callback from absolute timeline seconds to the target MIDI value
    pub fn infer_from_audio_and_midi_mel_stretch(
        &mut self,
        audio_mono: &[f32],
        sample_rate: u32,
        playback_rate: f64,
        start_sec: f64,
        midi_at_time: impl Fn(f64) -> f64,
        formant_shift_at_time: impl Fn(f64) -> f32,
    ) -> Result<Vec<f32>, String> {
        let model_sr = self.cfg.sampling_rate;

        // 1. Resample to the model rate and extract mel [n_mels, T_orig]. Formant acts at mel
        // extraction, so keyShift is sampled per source frame first; the curve is queried on the
        // source PCM timeline (`start_sec` is the segment start there; stretching follows).
        let hop_sec_src = (self.cfg.hop_size as f64) / (model_sr.max(1) as f64);
        let mel_orig = {
            let mut resample_buf = std::mem::take(&mut self.audio_resample_buf);
            let model_audio: &[f32] = if sample_rate == model_sr {
                audio_mono
            } else {
                linear_resample_mono_into(audio_mono, sample_rate, model_sr, &mut resample_buf);
                &resample_buf
            };
            let frame_count = mel_frame_count(model_audio.len(), self.cfg.hop_size);
            let shifts = formant_shifts_for_frames(
                &formant_shift_at_time,
                start_sec,
                hop_sec_src,
                frame_count,
            );
            let mel = extract_mel_with_shifts(self, model_audio, &shifts);
            self.audio_resample_buf = resample_buf;
            mel?
        };
        let t_orig = mel_orig.len() / self.cfg.num_mels;
        if t_orig == 0 {
            // Target PCM length after stretching.
            let target_len = ((audio_mono.len() as f64) / playback_rate).round().max(0.0) as usize;
            return Ok(vec![0.0; target_len]);
        }

        // 2. Target frame count after stretching: T_new = T_orig / playback_rate.
        let t_new = ((t_orig as f64) / playback_rate).round().max(1.0) as usize;

        // 3. Linear mel time interpolation [n_mels, T_orig] -> [n_mels, T_new].
        let mel_stretched = if (playback_rate - 1.0).abs() <= 1e-6 {
            mel_orig
        } else {
            interpolate_mel_time(&mel_orig, self.cfg.num_mels, t_orig, t_new)
        };

        // 4. Formant shift already took effect in step 1; stretch and formant are orthogonal axes.

        // 5. Build F0 [T_new], queried directly by timeline coordinates (pitch_edit / clip_midi
        // are already aligned to the timeline).
        let hop_sec = hop_sec_src;
        let f0: Vec<f32> = (0..t_new)
            .map(|i| {
                let abs_t = start_sec + (i as f64) * hop_sec;
                midi_to_hz(midi_at_time(abs_t))
            })
            .collect();

        // 6. Segmented inference (reusing the env-var controlled segment logic).
        let seg_frames = crate::env_config::nsf_hifigan_segment_frames().unwrap_or(0);
        // The default overlap shares its source with the main path (`chunk_overlap_frames()`);
        // separate numbers once drifted ("main path fixed, stretch path still noisy").
        let overlap_frames =
            crate::env_config::nsf_hifigan_overlap_frames().unwrap_or_else(chunk_overlap_frames);

        let y_vec: Vec<f32> = if seg_frames >= 16 && t_new > seg_frames {
            let overlap_frames = overlap_frames.min(seg_frames.saturating_sub(1));
            let step = seg_frames.saturating_sub(overlap_frames).max(1);

            let expected_total = t_new.saturating_mul(self.cfg.hop_size).max(1);
            let mut out = vec![0.0f32; expected_total];
            let mut wsum = vec![0.0f32; expected_total];
            let mut win: Vec<f32> = Vec::new();

            let mut s = 0usize;
            while s < t_new {
                let end = (s + seg_frames).min(t_new);
                let seg_t = end.saturating_sub(s).max(1);

                let mut mel_seg = vec![0.0f32; self.cfg.num_mels * seg_t];
                for m in 0..self.cfg.num_mels {
                    let src = &mel_stretched[m * t_new + s..m * t_new + end];
                    let dst = &mut mel_seg[m * seg_t..(m + 1) * seg_t];
                    dst.copy_from_slice(src);
                }
                let f0_seg = f0[s..end].to_vec();

                let y_seg = self.run_model(mel_seg, f0_seg, seg_t)?;
                let seg_expected = seg_t.saturating_mul(self.cfg.hop_size).max(1);
                let seg_samples = y_seg.len().min(seg_expected);

                // Same window and accumulation as the main path (`crate::seam`): equal-power window
                // normalized by the weight sum.
                let base = s.saturating_mul(self.cfg.hop_size);
                let ramp = overlap_frames.saturating_mul(self.cfg.hop_size);
                let fade_in = if s == 0 { 0 } else { ramp };
                let fade_out = if end >= t_new { 0 } else { ramp };
                crate::seam::chunk_window(
                    seg_samples,
                    fade_in,
                    fade_out,
                    crate::seam::FadeShape::EqualPower,
                    &mut win,
                );
                crate::seam::overlap_add(&mut out, &mut wsum, base, &y_seg[..seg_samples], &win);

                if end >= t_new {
                    break;
                }
                s += step;
            }

            crate::seam::normalize_by_wsum(&mut out, &wsum);
            out
        } else {
            self.run_model(mel_stretched, f0, t_new)?
        };

        // 7. Resample back to the original rate.
        let mut out = if model_sr == sample_rate {
            y_vec
        } else {
            linear_resample_mono(&y_vec, model_sr, sample_rate)
        };

        // 8. Align to the stretched target length. The mel tail-window loss and frame rounding
        // leave the output 1-2 model hops (~10 ms) short; a bare resize leaves a one-frame hard cut
        // at the content/zero boundary (a tail click while the fade gain is near 1; specific to the
        // HiFiGAN mel stretch). Fix: a ~2-hop linear tail ramp to 0, so later pads/truncates cut
        // at ~0.
        let target_len = ((audio_mono.len() as f64) / playback_rate).round().max(0.0) as usize;
        let ramp_samples = tail_ramp_samples(self.cfg.hop_size, model_sr, sample_rate);
        smooth_tail_then_align(&mut out, target_len, ramp_samples);
        Ok(out)
    }
}

/// Single mel stretch inference entry (thread-local session); additionally takes
/// `playback_rate` and stretches time in the mel domain.
pub fn infer_pitch_edit_mono_mel_stretch(
    audio_mono: &[f32],
    sample_rate: u32,
    playback_rate: f64,
    start_sec: f64,
    midi_at_time: impl Fn(f64) -> f64,
    formant_shift_at_time: impl Fn(f64) -> f32,
) -> Result<Vec<f32>, String> {
    // Non-blocking availability check: the real session build happens via TLS_SESSION below, on
    // demand on the calling thread, never synchronously on UI/command/snapshot paths.
    if !is_available() {
        return Err("nsf_hifigan: model unavailable".to_string());
    }

    TLS_SESSION.with(|cell| {
        let mut opt = cell.borrow_mut();

        // The epoch must be checked: `update_ort_ep` (device switch in the UI) invalidates TLS
        // caches through `SESSION_EPOCH`; without it long-lived render threads keep the old session
        // forever (switch silently ineffective, old EP resources not released). Same check as
        // `infer_pitch_edit_chunked_optimized`.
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

        sess.infer_from_audio_and_midi_mel_stretch(
            audio_mono,
            sample_rate,
            playback_rate,
            start_sec,
            midi_at_time,
            formant_shift_at_time,
        )
    })
}

/// Chunked mel stretch inference: long clips call [`infer_pitch_edit_mono_mel_stretch`] per
/// chunk, neighbors joined with an equal-power crossfade.
pub fn infer_pitch_edit_chunked_mel_stretch(
    mono_pcm: &[f32],
    sample_rate: u32,
    playback_rate: f64,
    start_sec: f64,
    midi_at_time: impl Fn(f64) -> f64 + Clone,
    formant_shift_at_time: impl Fn(f64) -> f32 + Clone,
    chunk_sec: f64,
    overlap_sec: f64,
) -> Result<Vec<f32>, String> {
    if mono_pcm.is_empty() {
        return Ok(vec![]);
    }

    let sr = sample_rate.max(1) as f64;
    let total_samples = mono_pcm.len();
    // chunk_samples is based on the (unstretched) source PCM length.
    let chunk_samples = ((chunk_sec * sr * playback_rate).round() as usize).max(1);
    // overlap_samples is also source-PCM based.
    let overlap_samples =
        ((overlap_sec * sr * playback_rate).round() as usize).min(chunk_samples.saturating_sub(1));

    // Total target length after stretching.
    let target_total = ((total_samples as f64) / playback_rate).round().max(0.0) as usize;

    // Single-chunk case.
    if total_samples <= chunk_samples {
        return infer_pitch_edit_mono_mel_stretch(
            mono_pcm,
            sample_rate,
            playback_rate,
            start_sec,
            midi_at_time,
            formant_shift_at_time,
        );
    }

    // Multi-chunk case: split by source PCM, mel-stretch each chunk independently, then join.
    let mut out = vec![0.0f32; target_total];
    let step = chunk_samples.saturating_sub(overlap_samples).max(1);

    let mut chunk_start = 0usize;
    // Only one bit is needed ("does a previous chunk exist"): the crossfade reads old content
    // straight from `out`, so storing the previous waveform would be a wasted copy.
    let mut have_prev_chunk = false;

    loop {
        let chunk_end = (chunk_start + chunk_samples).min(total_samples);
        let chunk_pcm = &mono_pcm[chunk_start..chunk_end];

        // Start time of this chunk on the timeline.
        let chunk_start_sec = start_sec + (chunk_start as f64) / sr / playback_rate;

        let chunk_result = infer_pitch_edit_mono_mel_stretch(
            chunk_pcm,
            sample_rate,
            playback_rate,
            chunk_start_sec,
            midi_at_time.clone(),
            formant_shift_at_time.clone(),
        )?;

        // Start position of this chunk in the output.
        let out_start = ((chunk_start as f64) / playback_rate).round() as usize;
        let chunk_len = chunk_result.len();

        // Output samples of the overlap region.
        let overlap_out_samples = ((overlap_samples as f64) / playback_rate).round() as usize;

        if have_prev_chunk {
            // Crossfade region.
            let xfade_len = overlap_out_samples.min(chunk_len);

            for i in 0..xfade_len {
                let t = (i as f64 + 0.5) / (xfade_len as f64).max(1.0);
                let angle = t * std::f64::consts::FRAC_PI_2;
                let w_curr = angle.sin() as f32;
                let w_prev = angle.cos() as f32;

                let out_idx = out_start + i;
                if out_idx >= target_total {
                    break;
                }
                let prev_val = out[out_idx];
                let curr_val = chunk_result.get(i).copied().unwrap_or(0.0);
                out[out_idx] = prev_val * w_prev + curr_val * w_curr;
            }

            // Part after the crossfade.
            for i in xfade_len..chunk_len {
                let out_idx = out_start + i;
                if out_idx >= target_total {
                    break;
                }
                out[out_idx] = chunk_result.get(i).copied().unwrap_or(0.0);
            }

            have_prev_chunk = true;
        } else {
            // First chunk.
            for i in 0..chunk_len {
                let out_idx = out_start + i;
                if out_idx >= target_total {
                    break;
                }
                out[out_idx] = chunk_result.get(i).copied().unwrap_or(0.0);
            }
            have_prev_chunk = true;
        }

        if chunk_end >= total_samples {
            break;
        }
        chunk_start += step;
    }

    Ok(out)
}
