//! Clip segment building: source slice or loop tiling, resample, channel conditioning, formant
//! morph and external time-stretch.
//!
//! Design notes: docs/backend/hifishifter-kernel/mixdown/segment.md

use super::plan::ActivePlan;
use super::resample::{
    build_loop_tiled_segment, linear_resample_interleaved, reverse_interleaved_frames,
};
use super::source::{
    clip_loop_tile, clip_source_read, media_duration_sec, SourceRead, SourceWindow,
};
use super::MixContext;
use crate::time_stretch::time_stretch_interleaved;
use std::path::Path;
use std::sync::Arc;

/// Mix segment buffer: owned PCM or a shared cache entry. A `formant_cache` hit returns an
/// `Arc<Vec<f32>>` that read-only paths share without a deep copy; `into_owned()` materializes
/// only when mutation is needed (pitch edit, breath mix-in).
pub(super) enum SegmentBuf {
    Owned(Vec<f32>),
    Shared(Arc<Vec<f32>>),
}

impl SegmentBuf {
    pub(super) fn as_slice(&self) -> &[f32] {
        match self {
            SegmentBuf::Owned(v) => v,
            SegmentBuf::Shared(a) => a,
        }
    }

    pub(super) fn len(&self) -> usize {
        self.as_slice().len()
    }

    /// Mutable access: a shared entry is materialized into owned first. In-place edits would
    /// poison the formant cache entry sharing the buffer; only a successful `try_unwrap`
    /// (cache evicted, sole owner) may edit without copying.
    pub(super) fn as_mut(&mut self) -> &mut Vec<f32> {
        match self {
            SegmentBuf::Owned(v) => v,
            SegmentBuf::Shared(a) => {
                let owned =
                    Arc::try_unwrap(std::mem::take(a)).unwrap_or_else(|a| a.as_ref().clone());
                *self = SegmentBuf::Owned(owned);
                match self {
                    SegmentBuf::Owned(v) => v,
                    SegmentBuf::Shared(_) => unreachable!("just materialized above"),
                }
            }
        }
    }

    /// Materializes into owned: zero-copy for a sole owner, deep copy otherwise.
    pub(super) fn into_owned(self) -> Vec<f32> {
        match self {
            SegmentBuf::Owned(v) => v,
            SegmentBuf::Shared(a) => Arc::try_unwrap(a).unwrap_or_else(|a| a.as_ref().clone()),
        }
    }

    /// For render-cache backfill: a shared buffer clones the Arc instead of copying the PCM.
    pub(super) fn to_shared(&self) -> Arc<Vec<f32>> {
        match self {
            SegmentBuf::Owned(v) => Arc::new(v.clone()),
            SegmentBuf::Shared(a) => Arc::clone(a),
        }
    }
}

/// Timeline placement of a segment inside its clip.
pub(super) struct SegmentTiming {
    /// Leading silence in timeline seconds (already divided by playback rate).
    pub(super) pre_silence_sec: f64,
    /// Loop: clip-local offset of the window start (the tiled segment covers only the window).
    pub(super) loop_seg_local_start_sec: f64,
}

/// Interleaved stereo segment of one clip at the output rate, plus its placement.
pub(super) struct ClipSegment {
    pub(super) buf: SegmentBuf,
    pub(super) timing: SegmentTiming,
}

/// Builds the clip's output-rate stereo segment from its source; `Ok(None)` skips the clip.
pub(super) fn build_clip_segment(
    ctx: &MixContext<'_>,
    plan: &ActivePlan<'_>,
    source: &SourceWindow,
) -> Result<Option<ClipSegment>, String> {
    let clip = plan.clip;
    let source_path = plan.source_path;
    let opts = ctx.opts;
    let sources = ctx.sources;
    let out_rate = ctx.out_rate;
    let start_sec = ctx.start_sec;
    let end_sec = ctx.end_sec;
    let debug = ctx.debug;
    let playback_rate = plan.playback_rate;

    let in_rate = source.sample_rate;
    let in_channels = source.channels as u16;
    let in_channels_usize = source.channels;
    // Media total frames come from the window, not the buffer length (see `MixdownPcm`).
    let in_frames = source.total_frames;
    if in_frames < 2 {
        return Ok(None);
    }

    // Source trimming is expressed in source-domain absolute seconds.
    // Non-Loop uses the consumption-window model (clip_playback_window_sec): forward
    // win = [ss, ss+len*r), reverse win = [se-len*r, se). Parts outside [0, D) render silent:
    // forward ss<0 / reverse se>D => leading silence. Direction matters: reverse ss<0 is tail
    // silence (the slice just gets shorter) and must never trigger leading silence, or the
    // content shifts later and audible parts are swallowed.
    let loop_mode = clip.loop_enabled;

    let total_sec = match media_duration_sec(in_rate, in_channels, in_frames) {
        Some(v) => v,
        None => return Ok(None),
    };
    if !(total_sec.is_finite() && total_sec > 0.0) {
        return Ok(None);
    }

    let (win_start_sec, win_end_sec) = crate::state::clip_playback_window_sec(clip);
    // clip_leading_silence_sec returns timeline seconds (already divided by playback_rate),
    // same source as the engine snapshot's pre_silence_sec; do not divide again.
    let pre_silence_sec = crate::state::clip_leading_silence_sec(clip, Some(total_sec));

    let slice_start_sec = win_start_sec.max(0.0);

    // -- segment building --
    // `clip_source_read` decides which part is read (same function the caller uses to fetch
    // the window); non-Loop slices by consumption window, Loop wraps modulo the whole file.
    let (loop_seg_local_start_sec, loop_advanced_anchor, loop_out_source_frames) = if loop_mode {
        clip_loop_tile(clip, in_rate, in_frames, (start_sec, end_sec))
    } else {
        (0.0, 0, 0usize)
    };
    let segment: Vec<f32> = match clip_source_read(clip, in_rate, in_frames, (start_sec, end_sec)) {
        SourceRead::None => return Ok(None),
        SourceRead::WholeMedia => {
            // Loop wrapping: the frame set is not one interval, so take the whole media.
            if !source.covers_whole_media() {
                return Err(format!(
                    "host PCM window does not cover loop wrap: have [{}, {}) of {in_frames}",
                    source.origin_frame,
                    source.origin_frame + source.frames()
                ));
            }
            build_loop_tiled_segment(
                &source.samples,
                in_channels_usize,
                loop_advanced_anchor,
                clip.reversed,
                loop_out_source_frames,
            )
        }
        SourceRead::Frames(range) => {
            let slice = source.slice(range.clone())?;
            if loop_mode {
                // No wrapping inside the interval (`clip_source_read` only returns one when
                // the media boundary is not crossed), so the anchor is relative to the
                // interval: forward from its head, reverse from its tail.
                let anchor = if clip.reversed { range.len() as i64 } else { 0 };
                build_loop_tiled_segment(
                    slice,
                    in_channels_usize,
                    anchor,
                    clip.reversed,
                    loop_out_source_frames,
                )
            } else {
                // Non-Loop: slice by consumption window, clamped to the media; the
                // out-of-domain part is expressed as leading/tail silence.
                slice.to_vec()
            }
        }
    };

    let mut segment = linear_resample_interleaved(&segment, in_channels_usize, in_rate, out_rate);

    // Loop reverse direction is already in the wrap indices; no overall reversal.
    if !loop_mode && clip.reversed {
        reverse_interleaved_frames(&mut segment, in_channels_usize);
    }

    // Channel conditioning (the only implementation of take-level channel_mode, see
    // channel_mode::condition_take_channels): mono is duplicated to stereo, stereo is
    // picked/swapped/downmixed per mode; output is always interleaved stereo.
    let segment = crate::channel_mode::condition_take_channels(
        &segment,
        in_channels,
        clip.take_channel_mode(),
    );
    let mut segment = SegmentBuf::Owned(segment);

    if let Some(params) = clip
        .formant_morph
        .as_ref()
        .filter(|params| params.enabled && sources.is_some())
    {
        segment = SegmentBuf::Owned(crate::formant_morph::apply_formant_morph_interleaved(
            segment.as_slice(),
            out_rate,
            2,
            params,
        )?);
    }
    if let Some(params) = clip
        .formant_morph
        .as_ref()
        .filter(|params| params.enabled && sources.is_none())
    {
        // The Loop key must encode the tiled interval actually consumed (anchor advance +
        // consumed frames): the segment content varies with the export window, and a fixed
        // [0, total_sec] key would let different windows hit one entry and poison each other
        // (get_or_compute does no length check). Normalized anchor frame + consumed frames
        // (converted to seconds) determine the segment content uniquely.
        let (key_start_sec, key_end_sec) = if loop_mode {
            // Shares the geometry values of the segment building above (loop_advanced_anchor /
            // loop_out_source_frames), so key and segment content correspond exactly.
            let start_frame = loop_advanced_anchor
                .rem_euclid(((total_sec * in_rate as f64).round() as i64).max(1));
            (
                start_frame as f64 / in_rate as f64,
                (start_frame + loop_out_source_frames as i64) as f64 / in_rate as f64,
            )
        } else {
            // Non-Loop: the key encodes the consumption window (forward/reverse both from
            // clip_playback_window_sec, paired with the snapshot realtime-domain lookup key).
            (slice_start_sec, win_end_sec)
        };
        let key = crate::formant_cache::make_formant_cache_key(
            &clip.id,
            Path::new(source_path),
            out_rate,
            key_start_sec,
            key_end_sec,
            clip.reversed && !loop_mode,
            clip.channel_mode,
            // Input here is already channel-conditioned; isolate from the realtime domain (raw
            // stereo + mode applied at mix time) with the preconditioned discriminator.
            true,
            // Offline Loop processes a wrapped tiled segment (from the anchor, clip-consumed
            // length), unlike the realtime domain's whole file in natural order: isolate with
            // the tiled_wrap discriminator so the domains cannot poison each other.
            loop_mode,
            params,
        );
        match crate::formant_cache::get_or_compute_formant_audio(
            key,
            segment.as_slice(),
            out_rate,
            params,
        ) {
            Ok(entry) => {
                // Shared cache entry, no deep copy: read-only paths use the Arc; into_owned
                // only when mutation is needed (apply_pitch_edit).
                segment = SegmentBuf::Shared(Arc::clone(&entry.pcm_stereo));
            }
            Err(err) => {
                if debug {
                    crate::log_limiter::emit_limited_key(
                        log::Level::Error,
                        "mixdown.formant-morph-failed",
                        format_args!(
                            "mixdown: formant morph failed; clip_id={} path={} err={}",
                            clip.id, source_path, err
                        ),
                    );
                }
            }
        }
    }

    // Pitch-preserving time-stretch:
    // - playback_rate == 1: keep source window duration as-is.
    // - playback_rate != 1: stretch the trimmed window to (src_len / playback_rate) in
    //   timeline time.
    // A synthesis processor that handles time stretch itself (handles_time_stretch = true,
    // e.g. vslib) skips the external stretch here; it happens inside the processor.
    let processor_handles_stretch =
        crate::pitch_editing::processor_should_handle_stretch(ctx.timeline, clip);
    // External SoundTouch stretch runs when: the processor does not stretch internally
    // (!processor_handles_stretch; World/HiFiGAN chains have a TimeStretchStage, vslib
    // stretches natively), or the pitch-edit chain will not run (!opts.apply_pitch_edit), so
    // internal stretching cannot trigger.
    if (playback_rate - 1.0).abs() > 1e-6 && (!processor_handles_stretch || !opts.apply_pitch_edit)
    {
        let seg_frames_in = segment.len() / 2;
        let target_frames = ((seg_frames_in as f64) / playback_rate).round().max(2.0) as usize;
        segment = SegmentBuf::Owned(time_stretch_interleaved(
            segment.as_slice(),
            2,
            out_rate,
            target_frames,
            opts.stretch,
        ));
    }

    // Loop: whole-file wrapping was done at segment building (build_loop_tiled_segment), so
    // the segment covers the clip's consumption and curves are read by absolute frame.
    Ok(Some(ClipSegment {
        buf: segment,
        timing: SegmentTiming {
            pre_silence_sec,
            loop_seg_local_start_sec,
        },
    }))
}
