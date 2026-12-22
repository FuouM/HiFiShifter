//! Mix stage: per-clip automation curves, fades and the frame loop into the output buffer.

use super::gain::{dyn_gain_at_sec, sample_automation_curve_at_sec};
use super::options::mixdown_cancelled;
use super::plan::ActivePlan;
use super::segment::{SegmentBuf, SegmentTiming};
use super::{MixContext, MixCounters};
use crate::error_code::ErrorCode;

/// Mixes one clip segment into `mix`; a clip whose window is empty contributes nothing.
pub(super) fn mix_clip(
    ctx: &MixContext<'_>,
    plan: &ActivePlan<'_>,
    timing: &SegmentTiming,
    segment: &SegmentBuf,
    mix: &mut [f32],
    counters: &mut MixCounters,
) -> Result<(), String> {
    let timeline = ctx.timeline;
    let clip = plan.clip;
    let opts = ctx.opts;
    let out_rate = ctx.out_rate;
    let start_sec = ctx.start_sec;
    let end_sec = ctx.end_sec;
    let out_frames = ctx.out_frames;
    let mix_progress = ctx.progress;
    let clip_index = plan.index;
    let gain = plan.gain;
    let clip_start_sec = plan.clip_start_sec;
    let clip_end_sec = plan.clip_end_sec;
    let clip_total_frames = plan.clip_total_frames;
    let loop_mode = clip.loop_enabled;
    let pre_silence_sec = timing.pre_silence_sec;
    let loop_seg_local_start_sec = timing.loop_seg_local_start_sec;

    // Extract the common volume / pan / dyn curves (mirrors snapshot.rs). Every algorithm is
    // applied by this function's mix stage; there is no "baked by the processor" exception.
    let (
        volume_curve,
        volume_curve_frame_period_ms,
        pan_curve,
        pan_curve_frame_period_ms,
        dyn_curve,
        dyn_orig,
        dyn_curve_frame_period_ms,
    ) = timeline
        .resolve_root_track_id(&clip.track_id)
        .and_then(|root| {
            let entry = timeline.params_by_root_track.get(&root)?;
            let volume = crate::pitch_editing::common_volume_curve_for_clip(entry, clip);
            let pan = crate::pitch_editing::common_pan_curve_for_clip(entry, clip);
            let dyn_orig_source = crate::pitch_editing::dyn_orig_curve_for_clip(entry, clip);
            // Same handling as the realtime engine: resolve sentinels, same denominator clamp,
            // one-cell buffer on the last frame (see `resolve_dyn_curves_for_audio`).
            let (dyn_curve, dyn_orig) =
                match crate::pitch_editing::common_dyn_curve_for_clip(entry, clip) {
                    Some(curve) => {
                        let resolved = crate::renderer::common_params::resolve_dyn_curves_for_audio(
                            curve,
                            dyn_orig_source,
                        );
                        let baseline = (!resolved.baseline.is_empty()).then_some(resolved.baseline);
                        (Some(resolved.target), baseline)
                    }
                    None => (None, None),
                };
            Some((
                volume,
                entry.frame_period_ms.max(0.1),
                pan,
                entry.frame_period_ms.max(0.1),
                dyn_curve,
                dyn_orig,
                entry.frame_period_ms.max(0.1),
            ))
        })
        .unwrap_or((None, 5.0, None, 5.0, None, None, 5.0));

    // Apply fades and gain (timeline-referenced). Fades are looked up by REAPER shape/curvature
    // (same formula core as the realtime engine and canvas rendering).
    let fade_in_frames = (clip.effective_fade_in_sec().max(0.0) * out_rate as f64)
        .round()
        .max(0.0) as usize;
    let fade_out_frames = (clip.effective_fade_out_sec().max(0.0) * out_rate as f64)
        .round()
        .max(0.0) as usize;
    let fade_in_lut = if fade_in_frames > 0 {
        Some(crate::fade_curves::global_fade_lut(
            clip.fade_in_shape,
            clip.fade_in_dir,
            false,
        ))
    } else {
        None
    };
    let fade_out_lut = if fade_out_frames > 0 {
        Some(crate::fade_curves::global_fade_lut(
            clip.fade_out_shape,
            clip.fade_out_dir,
            true,
        ))
    } else {
        None
    };

    let seg_frames = segment.len() / 2;
    // The mix loop reads `segment` per frame: resolve slice and length first to avoid a match
    // in the hot loop.
    let seg_buf = segment.as_slice();
    let seg_buf_len = seg_buf.len();
    // `clip_total_frames` is defined above (clip geometry); the reuse gate and this must agree.
    let pre_silence_frames = (pre_silence_sec * out_rate as f64).round().max(0.0) as usize;

    // Mix into output, considering overlap window.
    // The audio segment starts after pre_silence_sec (Loop: plus the clip-local offset of the
    // window start; the tiled segment covers only the window intersection) and lasts
    // seg_frames/out_rate.
    let seg_start_sec = clip_start_sec + pre_silence_sec + loop_seg_local_start_sec;
    let seg_end_sec = seg_start_sec + (seg_frames as f64) / out_rate as f64;

    // Loop: the tiled segment covers only [export window intersect clip], so frame offsets in
    // seg are window-relative; fade/volume/pan curves must be evaluated at the clip-local
    // absolute position, or partial exports retrigger fade-in at every window boundary.
    // Non-Loop: the offset is 0.
    let loop_local_offset_frames = if loop_mode {
        ((loop_seg_local_start_sec * out_rate as f64)
            .round()
            .max(0.0)) as usize
    } else {
        0usize
    };

    let clip_window_start = seg_start_sec.max(start_sec);
    let clip_window_end = seg_end_sec.min(end_sec).min(clip_end_sec);
    let window_len_sec = (clip_window_end - clip_window_start).max(0.0);
    if window_len_sec <= 1e-9 {
        return Ok(());
    }

    let out_offset_frames = ((clip_window_start - start_sec) * out_rate as f64)
        .round()
        .max(0.0) as usize;
    let seg_offset_frames = ((clip_window_start - seg_start_sec) * out_rate as f64)
        .round()
        .max(0.0) as usize;
    let frames_to_mix = ((window_len_sec) * out_rate as f64).round().max(0.0) as usize;

    // Clamp the loop bound by the output window only; the segment may be shorter than the clip
    // (deep stretch / window past the source), and out-of-range frames follow fade-out
    // semantics inside the loop. Do not truncate the fade tail at the loop bound (a hard cut
    // before the gain finished).
    let max_frames_to_mix = frames_to_mix.min(out_frames.saturating_sub(out_offset_frames));
    if max_frames_to_mix == 0 {
        return Ok(());
    }

    counters.mixed = counters.mixed.saturating_add(1);

    let has_volume_curve = volume_curve.is_some() && !volume_curve.as_ref().unwrap().is_empty();
    let has_pan_curve = pan_curve.is_some() && !pan_curve.as_ref().unwrap().is_empty();
    let has_dyn_curve = dyn_curve.as_ref().is_some_and(|c| !c.is_empty());
    let has_dyn_orig_curve = dyn_orig.as_ref().is_some_and(|c| !c.is_empty());
    // Fade-out (endpoint locking + shrink on content exhaustion), as in audio_engine/mix.rs:
    // last-frame progress exactly 1 => gain exactly 0 (no e<1 end step); when the segment runs
    // out the fade zone shrinks to [E-N, L] (E = content end) and the last frame decays by
    // the fade gain, avoiding hard-cut clicks.
    let default_zone_start = clip_total_frames.saturating_sub(fade_out_frames);
    // Loop: wrapped tiled content never runs out; no shrinking.
    let content_end_clip = if loop_mode {
        clip_total_frames
    } else {
        (pre_silence_frames
            .saturating_add(loop_local_offset_frames)
            .saturating_add(seg_offset_frames)
            .saturating_add(seg_frames))
        .min(clip_total_frames)
    };
    let fade_zone_start = if content_end_clip < default_zone_start {
        content_end_clip.saturating_sub(fade_out_frames)
    } else {
        default_zone_start
    };
    // Fades are applied through `fade_curves::ClipFade`, bit-identical with the App preview
    // (audio_engine/mix.rs). Per-frame-invariant parameters are built once outside the loop.
    let fade = crate::fade_curves::ClipFade {
        fade_in_frames: fade_in_frames as u64,
        fade_in_lut: fade_in_lut.as_deref().map(Vec::as_slice),
        fade_zone_start: fade_zone_start as u64,
        fade_out_frames: fade_out_frames as u64,
        fade_out_lut: fade_out_lut.as_deref().map(Vec::as_slice),
        clip_total_frames: clip_total_frames as u64,
    };
    let mut last_l: f32 = 0.0;
    let mut last_r: f32 = 0.0;
    let mut has_last: bool = false;
    for f in 0..max_frames_to_mix {
        if f % 4096 == 0 {
            if mixdown_cancelled(opts) {
                return Err(ErrorCode::ExportCancelled.code().to_string());
            }
            // Reuse the existing 4k-frame checkpoint to report intra-clip progress.
            mix_progress.report_intra(clip_index, f, max_frames_to_mix);
        }
        let oi = (out_offset_frames + f) * 2;
        let si = (seg_offset_frames + f) * 2;

        // Local position inside the CLIP (timeline), used for fades.
        // Loop: add the clip-local offset of the window start (see loop_local_offset_frames).
        let local_in_clip = pre_silence_frames
            .saturating_add(loop_local_offset_frames)
            .saturating_add(seg_offset_frames + f);
        if local_in_clip >= clip_total_frames {
            break;
        }

        let g = gain * fade.gain_at(local_in_clip as u64);
        if g <= 0.0 {
            continue;
        }

        // Content exhausted: with fade active the last frame keeps decaying by the fade gain
        // (smooth ~1 -> 0 from E on); without fade keep the "out of range is silent" semantics.
        let seg_avail = si + 1 < seg_buf_len;
        if !seg_avail {
            if fade_out_frames > 0
                && local_in_clip >= fade_zone_start
                && local_in_clip < clip_total_frames
                && has_last
            {
                // Only compute when a curve exists.
                let abs_sec = clip_start_sec + (local_in_clip as f64 / out_rate as f64);
                let mut final_g = g;
                if has_volume_curve {
                    let vol = sample_automation_curve_at_sec(
                        volume_curve,
                        abs_sec,
                        volume_curve_frame_period_ms,
                        1.0,
                    );
                    final_g *= vol;
                }
                if has_dyn_curve || has_dyn_orig_curve {
                    final_g *= dyn_gain_at_sec(
                        dyn_curve.as_deref(),
                        dyn_orig.as_deref(),
                        abs_sec,
                        dyn_curve_frame_period_ms,
                    );
                }
                let pan = if has_pan_curve {
                    sample_automation_curve_at_sec(
                        pan_curve,
                        abs_sec,
                        pan_curve_frame_period_ms,
                        0.0,
                    )
                } else {
                    0.0
                }
                .clamp(-1.0, 1.0);
                let (left_gain, right_gain) = if pan <= 0.0 {
                    (1.0, 1.0 + pan)
                } else {
                    (1.0 - pan, 1.0)
                };
                mix[oi] += last_l * final_g * left_gain;
                mix[oi + 1] += last_r * final_g * right_gain;
            }
            continue;
        }
        last_l = seg_buf[si];
        last_r = seg_buf[si + 1];
        has_last = true;

        // Only compute when a curve exists.
        let mut final_g = g;
        let abs_sec = clip_start_sec + (local_in_clip as f64 / out_rate as f64);
        if has_volume_curve {
            let vol = sample_automation_curve_at_sec(
                volume_curve,
                abs_sec,
                volume_curve_frame_period_ms,
                1.0,
            );
            final_g *= vol;
        }
        if has_dyn_curve || has_dyn_orig_curve {
            final_g *= dyn_gain_at_sec(
                dyn_curve.as_deref(),
                dyn_orig.as_deref(),
                abs_sec,
                dyn_curve_frame_period_ms,
            );
        }

        let pan = if has_pan_curve {
            sample_automation_curve_at_sec(pan_curve, abs_sec, pan_curve_frame_period_ms, 0.0)
        } else {
            0.0
        }
        .clamp(-1.0, 1.0);
        // Linear balance: center keeps both channel gains at 1, avoiding center attenuation.
        let (left_gain, right_gain) = if pan <= 0.0 {
            (1.0, 1.0 + pan)
        } else {
            (1.0 - pan, 1.0)
        };

        mix[oi] += last_l * final_g * left_gain;
        mix[oi + 1] += last_r * final_g * right_gain;
    }

    Ok(())
}
