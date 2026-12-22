use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

use arc_swap::ArcSwap;

use super::metronome::MetronomeRt;
use super::metronome::MetronomeVoices;
use super::types::EngineClip;
use super::types::EngineSnapshot;
use super::types::LiveCurve;
use super::types::LiveGainFrame;
use super::types::LiveGainRampState;
use super::util::clamp11;

/// Crossfade length (ms) between old and new renders at a snapshot switch. Time-based, not a
/// fixed frame count (see the design notes): 20 ms hides DC / phase / gain differences.
const SNAPSHOT_XFADE_MS: f32 = 20.0;

/// Fade-out length (ms) on freeze (waiting for render) and fade-in length on resume. A hard cut
/// to digital silence is a textbook pop, so the already-played content is faded out briefly
/// and faded in again with the same length on resume.
const WAIT_RAMP_MS: f32 = 5.0;

/// Linear ramp length (ms) for static gain drags: same order as WAIT_RAMP_MS, long enough to
/// remove steps, short enough to avoid audible lag. The total length is kept exactly across
/// audio blocks (see LiveGainRampState::gain_at).
const LIVE_GAIN_RAMP_MS: f32 = 5.0;

/// Milliseconds to frames (at least 1, so a zero-length ramp does not degrade to a hard cut).
#[inline]
fn ms_to_frames(ms: f32, sample_rate: u32) -> usize {
    ((ms / 1000.0) * sample_rate.max(1) as f32).round().max(1.0) as usize
}

/// Unsigned 16-bit silence level (0x8000), keeping the waveform centered.
// Silence sample of the u16 output format (f32 0.0 maps to the i16/u16 midpoint). `pub` so
// engine.rs's panic recovery reuses it (32767 would give a 1 LSB step).
pub(crate) const U16_SILENCE: u16 = 32768;

/// Map a [-1, 1] sample to unsigned 16-bit with 0x8000 as the zero point.
#[inline]
fn f32_to_u16(v: f32) -> u16 {
    ((v * 32768.0) + 32768.0).round().clamp(0.0, 65535.0) as u16
}

#[derive(Default)]
pub(crate) struct SnapshotTransitionState {
    current_snapshot: Option<Arc<EngineSnapshot>>,
    fade_from_snapshot: Option<Arc<EngineSnapshot>>,
    fade_remaining_frames: usize,
    /// **Total** frames of this crossfade (by sample rate); initial `fade_remaining_frames`.
    fade_total_frames: usize,
    /// Tail samples (interleaved stereo) of the last ready block before the freeze. Ramped to 0
    /// once on freeze instead of a hard cut; this is not stale playback (position does not advance,
    /// the pre-edit snapshot is never used). See the freeze branch of `mix_into_scratch_stereo`.
    hold_tail: Vec<f32>,
    /// Whether `hold_tail` is valid (false: freeze outputs silence directly).
    hold_valid: bool,
    /// Frames of the resume fade-in already done.
    resume_done_frames: usize,
    /// Total frames of the resume fade-in (0 = not resuming).
    resume_total_frames: usize,
}

/// RT-local per-track meter scratch. Lives entirely inside the audio
/// callback thread: `track_peaks` holds the running max amplitude per
/// track slot (index = `snap.track_ids` position) for the current block.
#[derive(Default)]
pub(crate) struct TrackMeterScratch {
    track_peaks: Vec<f32>,
}

impl TrackMeterScratch {
    fn reset(&mut self, track_count: usize) {
        if self.track_peaks.len() < track_count {
            // Grows only when the project gains tracks; rare and bounded.
            self.track_peaks.resize(track_count, 0.0);
        }
        for p in self.track_peaks.iter_mut() {
            *p = 0.0;
        }
    }
}

/// Fault code registered on the RT side and logged by the meter thread. Audio thread: write
/// one atomic only, never log or do I/O there (see the design notes).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum RtFault {
    /// Audio callback panic on an f32 stream.
    PanicF32,
    /// Audio callback panic on an i16 stream.
    PanicI16,
    /// Audio callback panic on a u16 stream.
    PanicU16,
    /// Stream error reported by cpal.
    StreamError,
}

impl RtFault {
    fn code(self) -> u64 {
        match self {
            Self::PanicF32 => 1,
            Self::PanicI16 => 2,
            Self::PanicU16 => 3,
            Self::StreamError => 4,
        }
    }

    fn from_code(raw: u64) -> Option<Self> {
        match raw {
            1 => Some(Self::PanicF32),
            2 => Some(Self::PanicI16),
            3 => Some(Self::PanicU16),
            4 => Some(Self::StreamError),
            _ => None,
        }
    }

    /// Log text produced on the meter thread.
    pub(crate) fn log_message(self) -> &'static str {
        match self {
            Self::PanicF32 => "AudioEngine: panic in audio callback (f32); silencing output",
            Self::PanicI16 => "AudioEngine: panic in audio callback (i16); silencing output",
            Self::PanicU16 => "AudioEngine: panic in audio callback (u16); silencing output",
            Self::StreamError => "AudioEngine: stream error reported by the audio backend",
        }
    }
}

/// Lock-free handoff of per-track block peaks from the audio callback to
/// the meter thread. The RT side only writes fixed atomic slots (no locks,
/// no allocation); the meter thread polls `generation` and publishes the
/// values into the shared `meter_state` map, keeping stderr logging and
/// map rebuilds off the RT thread.
pub(crate) struct TrackMeterBus {
    /// f32 bits of each track slot's latest block peak.
    slots: Vec<AtomicU32>,
    generation: AtomicU64,
    /// Position of the block that entered "transport waiting for render"
    /// (waiting in place for the background render: position frozen, silent output, 0 = none).
    /// Drained + logged by the meter thread.
    transport_wait_pos: AtomicU64,
    /// Position of the last block that rendered silence while a clip was
    /// still pending synthesis. Debug aid, drained by the meter thread.
    pending_pos: AtomicU64,
    /// Fault code registered on the RT side (0 = none); see [`RtFault`]. Drained + logged by the
    /// meter thread.
    rt_fault: AtomicU64,
}

impl TrackMeterBus {
    pub(crate) fn with_capacity(capacity: usize) -> Self {
        Self {
            slots: (0..capacity).map(|_| AtomicU32::new(0)).collect(),
            generation: AtomicU64::new(0),
            transport_wait_pos: AtomicU64::new(0),
            pending_pos: AtomicU64::new(0),
            rt_fault: AtomicU64::new(0),
        }
    }

    /// RT side: registers a fault. **No allocation, no lock, no I/O**: a single atomic write.
    pub(crate) fn record_rt_fault(&self, fault: RtFault) {
        self.rt_fault.store(fault.code(), Ordering::Relaxed);
    }

    /// Meter thread: takes the fault code (cleared on take, so one fault logs once).
    pub(crate) fn take_rt_fault(&self) -> Option<RtFault> {
        RtFault::from_code(self.rt_fault.swap(0, Ordering::Relaxed))
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation.load(Ordering::Relaxed)
    }

    pub(crate) fn slot_peak(&self, slot: usize) -> f32 {
        f32::from_bits(
            self.slots
                .get(slot)
                .map(|s| s.load(Ordering::Relaxed))
                .unwrap_or(0),
        )
    }

    /// Drain the recorded transport-wait position (0 if none recorded).
    pub(crate) fn take_transport_wait_pos(&self) -> u64 {
        self.transport_wait_pos.swap(0, Ordering::Relaxed)
    }

    /// Drain the recorded pending-clip position (0 if none recorded).
    pub(crate) fn take_pending_pos(&self) -> u64 {
        self.pending_pos.swap(0, Ordering::Relaxed)
    }

    /// RT side: publish one block of per-track peaks (0.0 for silent slots).
    fn publish_block(&self, peaks: &[f32], track_count: usize) {
        for (slot, peak) in peaks.iter().take(track_count).enumerate() {
            if let Some(s) = self.slots.get(slot) {
                s.store(peak.to_bits(), Ordering::Relaxed);
            }
        }
        for slot in peaks.len()..track_count {
            if let Some(s) = self.slots.get(slot) {
                s.store(0.0f32.to_bits(), Ordering::Relaxed);
            }
        }
        self.generation.fetch_add(1, Ordering::Relaxed);
    }
}

/// Samples an automation curve at an absolute frame. **Out of range = hold-last.** Counterpart
/// of the render side's `renderer::chain::sample_curve_at_abs_sec`: both handle the same
/// `breath_gain` curve, so out-of-range semantics must agree or preview and export diverge.
/// `pub(crate)` because the `renderer::chain` consistency test calls it.
pub(crate) fn sample_automation_curve(
    curve: Option<&[f32]>,
    abs_frame: u64,
    sample_rate: u32,
    frame_period_ms: f64,
    default_value: f32,
) -> f32 {
    let Some(curve) = curve else {
        return default_value;
    };
    if curve.is_empty() {
        return default_value;
    }

    let fp = frame_period_ms.max(0.1);
    let abs_sec = abs_frame as f64 / sample_rate.max(1) as f64;
    let idx_f = (abs_sec * 1000.0) / fp;
    if !idx_f.is_finite() {
        return default_value;
    }
    let i0 = (idx_f.floor().max(0.0) as usize).min(curve.len().saturating_sub(1));
    let i1 = (i0 + 1).min(curve.len().saturating_sub(1));
    let frac = (idx_f - i0 as f64).clamp(0.0, 1.0) as f32;
    let a = curve.get(i0).copied().unwrap_or(default_value);
    let b = curve.get(i1).copied().unwrap_or(a);
    a + (b - a) * frac
}

/// Linear-balance pan: center keeps both channels at 1.0; hard left/right mutes the other side.
#[inline]
fn pan_gains(pan: f32) -> (f32, f32) {
    let pan = pan.clamp(-1.0, 1.0);
    if pan <= 0.0 {
        (1.0, 1.0 + pan)
    } else {
        (1.0 - pan, 1.0)
    }
}

/// Gain of the dynamics (DYN) curve at an absolute frame: `gain = target / max(original, floor)`
/// (both in the ratio domain), with guards:
/// - **no curve** -> 1.0 (the track group does not use dynamics);
/// - **no original baseline** (analysis not ready) -> 1.0, never invent a gain;
/// - original below the silence floor -> denominator clamped, gain **bounded** (content-free
///   frames not amplified); attenuation / silence still apply (see `compute_dyn_gain`);
/// - target is the `DYN_FOLLOW_ORIG` sentinel -> 1.0 (defensive: curves are resolved at assembly,
///   see `resolve_dyn_sentinels_for_audio`).
///
/// Sampling matches volume/pan (`sample_automation_curve`), so all three align on one timeline.
#[inline]
fn dyn_gain_at(
    clip: &EngineClip,
    abs_frame: u64,
    live: Option<&hifishifter_kernel::renderer::common_params::AudioDynCurves>,
) -> f32 {
    let (target_curve, orig_curve) = match live {
        Some(curves) if !curves.target.is_empty() => (
            Some(curves.target.as_slice()),
            Some(curves.baseline.as_slice()),
        ),
        Some(_) => return 1.0,
        None => (
            clip.dyn_curve.as_deref().map(|v| v.as_slice()),
            clip.dyn_orig_curve.as_deref().map(|v| v.as_slice()),
        ),
    };
    if target_curve.is_none_or(|c| c.is_empty()) {
        return 1.0;
    }
    // DYN-specific sampler: out of range falls back to the follow-original sentinel, not the last
    // value, or the last drawn target would be held to the end of the curve (last-point pollution).
    let target = hifishifter_kernel::renderer::common_params::sample_dyn_curve_at_frame(
        target_curve,
        abs_frame,
        clip.src.sample_rate,
        clip.dyn_curve_frame_period_ms,
    );
    // Sentinel: follow the original, no change (no need to sample the original curve).
    if target < 0.0 {
        return 1.0;
    }
    // With a missing (or empty) baseline derive no gain: the sampler's fallback is a placeholder,
    // and target / fallback would invent a gain (once seen as max gain).
    let Some(orig_curve) = orig_curve.filter(|c| !c.is_empty()) else {
        return 1.0;
    };
    let orig = sample_automation_curve(
        Some(orig_curve),
        abs_frame,
        clip.src.sample_rate,
        clip.dyn_curve_frame_period_ms,
        // 0.0 = "no baseline data for this frame" (denominator side). Not DYN_SILENCE_FLOOR, which
        // would treat data-less frames as content-free and reject any target above -60 dBFS as an
        // amplification request, silently disabling the curve at baseline gaps.
        0.0,
    );
    hifishifter_kernel::renderer::common_params::compute_dyn_gain(target, orig)
}

/// Applies the common volume / pan / dynamics automation to one PCM frame.
#[cfg(test)]
#[inline]
fn apply_mix_automation(clip: &EngineClip, abs_frame: u64, l: f32, r: f32) -> (f32, f32) {
    apply_mix_automation_with_live(clip, abs_frame, l, r, None, None)
}

#[inline]
fn apply_mix_automation_with_live(
    clip: &EngineClip,
    abs_frame: u64,
    l: f32,
    r: f32,
    live_dyn: Option<&hifishifter_kernel::renderer::common_params::AudioDynCurves>,
    live_volume: Option<&LiveCurve>,
) -> (f32, f32) {
    let vol = match live_volume {
        Some(curve) => sample_automation_curve(
            Some(curve.curve.as_slice()),
            abs_frame,
            clip.src.sample_rate,
            curve.frame_period_ms,
            1.0,
        ),
        None => sample_automation_curve(
            clip.volume_curve.as_deref().map(|v| v.as_slice()),
            abs_frame,
            clip.src.sample_rate,
            clip.volume_curve_frame_period_ms,
            1.0,
        ),
    };
    let pan = sample_automation_curve(
        clip.pan_curve.as_deref().map(|v| v.as_slice()),
        abs_frame,
        clip.src.sample_rate,
        clip.pan_curve_frame_period_ms,
        0.0,
    );
    let dyn_gain = dyn_gain_at(clip, abs_frame, live_dyn);
    let (left_gain, right_gain) = pan_gains(pan);
    let gain = vol * dyn_gain;
    (l * gain * left_gain, r * gain * right_gain)
}

/// Realtime sample mapping of the Take channel mode (same semantics as offline
/// `condition_take_channels`). Only for the **source PCM** path; zero allocation (plane selects,
/// MonoMix is one add per sample).
fn apply_take_channel_mode(
    left: f32,
    right: f32,
    mode: hifishifter_kernel::channel_mode::TakeChannelMode,
) -> (f32, f32) {
    match mode {
        hifishifter_kernel::channel_mode::TakeChannelMode::Normal => (left, right),
        hifishifter_kernel::channel_mode::TakeChannelMode::Swap => (right, left),
        hifishifter_kernel::channel_mode::TakeChannelMode::MonoMix => {
            let v = (left + right) * 0.5;
            (v, v)
        }
        hifishifter_kernel::channel_mode::TakeChannelMode::MonoLeft => (left, left),
        hifishifter_kernel::channel_mode::TakeChannelMode::MonoRight => (right, right),
    }
}

/// Samples the clip's raw PCM at a local frame (no gain/fade, but with volume/pan automation).
/// None means the frame is silent (out of range, leading silence, ...).
#[cfg(test)]
#[inline]
fn sample_clip_pcm(clip: &EngineClip, local: u64, local_adj: f64) -> Option<(f32, f32)> {
    sample_clip_pcm_with_live(clip, local, local_adj, None, None)
}

#[inline]
fn sample_clip_pcm_with_live(
    clip: &EngineClip,
    local: u64,
    local_adj: f64,
    live_dyn: Option<&hifishifter_kernel::renderer::common_params::AudioDynCurves>,
    live_volume: Option<&LiveCurve>,
) -> Option<(f32, f32)> {
    let abs_frame = clip.start_frame.saturating_add(local);
    let raw = if let Some(ref rendered) = clip.rendered_pcm {
        let idx = (local as usize) * 2;
        if idx + 1 >= rendered.len() {
            // rendered_pcm exists but out of range: silence
            None
        } else {
            let mut left = rendered[idx];
            let mut right = rendered[idx + 1];
            if let Some(ref breath_noise) = clip.breath_noise_pcm {
                if idx + 1 < breath_noise.len() {
                    let gain = sample_automation_curve(
                        clip.breath_curve.as_deref().map(|v| v.as_slice()),
                        abs_frame,
                        clip.src.sample_rate,
                        clip.breath_curve_frame_period_ms,
                        1.0,
                    );
                    left += breath_noise[idx] * gain;
                    right += breath_noise[idx + 1] * gain;
                }
            }
            Some((left, right))
        }
    } else {
        // A clip needing synthesis but not yet rendered has already returned in the render branch
        // (calling convention); only "no synthesis, sample source PCM" is handled here.
        let src_frame_f = local_adj * clip.playback_rate;
        let src_frame = src_frame_f.round();

        // -- Loop: modulo wrap over the whole media buffer --
        // src(t) = floor_mod(anchor ± t*rate, D): forward from source_start upward, reversed from
        // source_end downward, wrapping at the file boundary (REAPER Loop source behaviour).
        if let Some(anchor) = clip.loop_anchor_frame {
            let total = clip.src.frames.max(1) as i64;
            let idx_i = if clip.reversed {
                anchor - src_frame as i64
            } else {
                anchor + src_frame as i64
            };
            let idx = idx_i.rem_euclid(total) as usize;
            let base = idx * 2;
            if base + 1 < clip.src.pcm.len() {
                Some(apply_take_channel_mode(
                    clip.src.pcm[base],
                    clip.src.pcm[base + 1],
                    clip.channel_mode,
                ))
            } else {
                None
            }
        } else {
            let src_frame_u = if src_frame >= 0.0 {
                src_frame as u64
            } else {
                0
            };
            let range = clip.src_end_frame.saturating_sub(clip.src_start_frame);
            if range == 0 {
                return None;
            }
            let src_abs = if clip.reversed {
                if src_frame_u >= range {
                    clip.src_end_frame
                } else {
                    clip.src_end_frame
                        .saturating_sub(1)
                        .saturating_sub(src_frame_u)
                }
            } else {
                src_frame_u.saturating_add(clip.src_start_frame)
            };
            if src_abs >= clip.src_end_frame {
                if clip.repeat {
                    let src_off = src_frame_u % range;
                    let looped = if clip.reversed {
                        clip.src_end_frame.saturating_sub(1).saturating_sub(src_off)
                    } else {
                        clip.src_start_frame + src_off
                    };
                    let idx = (looped as usize) * 2;
                    if idx + 1 < clip.src.pcm.len() {
                        Some(apply_take_channel_mode(
                            clip.src.pcm[idx],
                            clip.src.pcm[idx + 1],
                            clip.channel_mode,
                        ))
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                let idx = (src_abs as usize) * 2;
                if idx + 1 < clip.src.pcm.len() {
                    Some(apply_take_channel_mode(
                        clip.src.pcm[idx],
                        clip.src.pcm[idx + 1],
                        clip.channel_mode,
                    ))
                } else {
                    None
                }
            }
        }
    };

    raw.map(|(left, right)| {
        apply_mix_automation_with_live(clip, abs_frame, left, right, live_dyn, live_volume)
    })
}

/// Borrows needed by the RT side to play one preview frame.
pub(crate) struct LiveGainPlayback<'a> {
    pub(crate) frame: &'a LiveGainFrame,
    pub(crate) ramp: &'a mut LiveGainRampState,
}

impl LiveGainRampState {
    /// Snapshot generation change: resets current to the new snapshot's authoritative gain. Only
    /// on the first block after the worker publishes a snapshot; no allocation.
    fn prepare(&mut self, snap: &EngineSnapshot) {
        let ptr = snap as *const EngineSnapshot as usize;
        if ptr == self.snapshot_ptr {
            return;
        }
        self.snapshot_ptr = ptr;
        if snap.clips.len() > self.current.len() {
            self.enabled = false;
            return;
        }
        self.enabled = true;
        for (index, clip) in snap.clips.iter().enumerate() {
            self.current[index] = clip.gain;
            self.step[index] = 0.0;
            self.remaining[index] = 0;
        }
        for index in snap.clips.len()..self.current.len() {
            self.remaining[index] = 0;
        }
    }

    /// Advances one frame and returns the gain used. A new target arriving mid-ramp
    /// (remaining > 0) does **not** interrupt the current segment: it finishes its 5 ms (landing on
    /// the old target) and the next segment starts from there, so the delay is at most 5 ms
    /// (inaudible when dragging); `remaining` is kept across blocks.
    #[inline]
    fn gain_at(&mut self, index: usize, target: f32, sample_rate: u32) -> f32 {
        if !self.enabled || index >= self.current.len() {
            return target;
        }
        if self.remaining[index] == 0 {
            let current = self.current[index];
            if target == current {
                return target;
            }
            let frames = ms_to_frames(LIVE_GAIN_RAMP_MS, sample_rate).min(u16::MAX as usize);
            self.remaining[index] = frames.max(1) as u16;
            self.step[index] = (target - current) / frames.max(1) as f32;
        }
        self.current[index] += self.step[index];
        self.remaining[index] = self.remaining[index].saturating_sub(1);
        if self.remaining[index] == 0 {
            self.current[index] = target;
        }
        self.current[index]
    }
}

#[cfg(test)]
pub(crate) fn mix_snapshot_clips_into_scratch(
    frames: usize,
    snap: &EngineSnapshot,
    pos0: u64,
    pos1: u64,
    scratch: &mut [f32],
    meter: Option<&mut TrackMeterScratch>,
) {
    mix_snapshot_clips_into_scratch_with_live(frames, snap, pos0, pos1, scratch, meter, None);
}

fn mix_snapshot_clips_into_scratch_with_live(
    _frames: usize,
    snap: &EngineSnapshot,
    pos0: u64,
    pos1: u64,
    scratch: &mut [f32],
    meter: Option<&mut TrackMeterScratch>,
    live: Option<LiveGainPlayback<'_>>,
) {
    let (live_frame, mut live_ramp) = match live {
        Some(live) => (Some(live.frame), Some(live.ramp)),
        None => (None, None),
    };
    if let Some(ramp) = live_ramp.as_deref_mut() {
        ramp.prepare(snap);
    }
    let mut meter = meter;
    let has_meter = meter.is_some();

    for (clip_index, clip) in snap.clips.iter().enumerate() {
        let clip_start = clip.start_frame;
        let clip_end = clip.start_frame.saturating_add(clip.length_frames);
        if clip_end <= pos0 || clip_start >= pos1 {
            continue;
        }

        let overlap_start = clip_start.max(pos0);
        let overlap_end = clip_end.min(pos1);
        if overlap_end <= overlap_start {
            continue;
        }

        // Meter slot lookup happens once per clip (not per frame); it only
        // costs a few short string compares against snap.track_ids.
        let meter_slot = if has_meter {
            snap.track_ids.iter().position(|id| id == &clip.track_id)
        } else {
            None
        };
        if let (Some(m), Some(slot)) = (meter.as_deref_mut(), meter_slot) {
            if m.track_peaks.len() <= slot {
                m.track_peaks.resize(slot + 1, 0.0);
            }
        }

        let out_off = (overlap_start - pos0) as usize;
        let clip_off = overlap_start - clip_start;
        let mix_frames = (overlap_end - overlap_start) as usize;

        let live_gain_target = live_frame
            .and_then(|frame| frame.gains.get(clip_index))
            .copied()
            .filter(|gain| gain.is_finite())
            .unwrap_or(clip.gain);
        let live_dyn = live_frame
            .and_then(|frame| frame.dyn_curves.get(clip_index))
            .and_then(|curves| curves.as_deref());
        let live_volume = live_frame
            .and_then(|frame| frame.volume_curves.get(clip_index))
            .and_then(|curve| curve.as_deref());
        let live_fade = live_frame
            .and_then(|frame| frame.fades.get(clip_index))
            .and_then(|fade| fade.as_ref());

        // Fade-out (endpoint lock + content-exhausted shrink):
        // - Endpoint lock: the last frame of the N-frame range has progress exactly 1, so gain is
        //   exactly 0 (the old `1-remain/N` left a (1/N)^e step for e<1 curves: a click).
        // - Content exhausted: a deeply stretched clip (rate 0.3..0.5) can run out of source
        //   before/inside the fade zone (sample_clip_pcm returns None); silencing then hard-cuts at
        //   high gain. The fade range shrinks to [E-N, L] (E = content end) and the last frame
        //   decays by the fade gain after E: no steps.
        let fade_in_frames = live_fade
            .map(|fade| fade.fade_in_frames)
            .unwrap_or(clip.fade_in_frames);
        let fade_out_frames = live_fade
            .map(|fade| fade.fade_out_frames)
            .unwrap_or(clip.fade_out_frames);
        let default_zone_start = clip.length_frames.saturating_sub(fade_out_frames);
        let content_end = clip_content_end_frame(clip);
        let fade_zone_start = match content_end {
            Some(end) if end < default_zone_start => end.saturating_sub(fade_out_frames),
            _ => default_zone_start,
        };
        // Fades are applied through the kernel's fade_curves::ClipFade (frame-center fade-in,
        // endpoint-locked fade-out, content-exhausted shrink), bit-identical with export
        // (mixdown.rs), so preview/export drift cannot recur. Per-frame constants are built once.
        let fade_in_lut = live_fade
            .and_then(|fade| fade.fade_in_lut.as_deref())
            .map(|lut| lut.as_slice())
            .or(clip.fade_in_lut.as_deref().map(|lut| lut.as_slice()));
        let fade_out_lut = live_fade
            .and_then(|fade| fade.fade_out_lut.as_deref())
            .map(|lut| lut.as_slice())
            .or(clip.fade_out_lut.as_deref().map(|lut| lut.as_slice()));
        let fade = hifishifter_kernel::fade_curves::ClipFade {
            fade_in_frames,
            fade_in_lut,
            fade_zone_start,
            fade_out_frames,
            fade_out_lut,
            clip_total_frames: clip.length_frames,
        };
        let mut last_l: f32 = 0.0;
        let mut last_r: f32 = 0.0;
        let mut has_last: bool = false;

        for f in 0..mix_frames {
            let local = clip_off + f as u64;

            let local_i64 = if local > i64::MAX as u64 {
                continue;
            } else {
                local as i64
            };
            let local_adj_i64 = local_i64.saturating_add(clip.local_src_offset_frames);
            if local_adj_i64 < 0 {
                continue;
            }
            let local_adj = local_adj_i64 as f64;

            let base_gain = match live_ramp.as_deref_mut() {
                Some(ramp) => ramp.gain_at(clip_index, live_gain_target, snap.sample_rate),
                None => live_gain_target,
            };
            let g = base_gain * fade.gain_at(local);
            if g == 0.0 {
                continue;
            }

            let oi = (out_off + f) * 2;
            let Some((l, r)) =
                sample_clip_pcm_with_live(clip, local, local_adj, live_dyn, live_volume)
            else {
                // Content exhausted: with the fade active, hold the last frame decaying by the fade
                // gain (~1 to 0 from E), avoiding a hard cut at high gain; inactive keeps the
                // out-of-range silence. The criterion must share its source with fade_zone_start:
                // both read the **effective** fade-out (`fade_out_frames`, incl. live drag),
                // not the persistent `clip.fade_out_frames`.
                if fade_out_frames > 0
                    && local >= fade_zone_start
                    && local < clip.length_frames
                    && has_last
                {
                    let mixed_l = last_l * g;
                    let mixed_r = last_r * g;
                    scratch[oi] += mixed_l;
                    scratch[oi + 1] += mixed_r;
                    if let (Some(m), Some(slot)) = (meter.as_deref_mut(), meter_slot) {
                        let peak = &mut m.track_peaks[slot];
                        let l_abs = mixed_l.abs();
                        let r_abs = mixed_r.abs();
                        if l_abs > *peak {
                            *peak = l_abs;
                        }
                        if r_abs > *peak {
                            *peak = r_abs;
                        }
                    }
                }
                continue;
            };
            last_l = l;
            last_r = r;
            has_last = true;
            let mixed_l = l * g;
            let mixed_r = r * g;
            scratch[oi] += mixed_l;
            scratch[oi + 1] += mixed_r;
            if let (Some(m), Some(slot)) = (meter.as_deref_mut(), meter_slot) {
                let peak = &mut m.track_peaks[slot];
                let l_abs = mixed_l.abs();
                let r_abs = mixed_r.abs();
                if l_abs > *peak {
                    *peak = l_abs;
                }
                if r_abs > *peak {
                    *peak = r_abs;
                }
            }
        }
    }
}

/// Estimates the clip's content end (output frame domain, the first "no content" frame; below
/// clip.length_frames when e.g. deep stretch leaves too little content). `None` = content does
/// not run out inside this clip (repeat / Loop wrap / content covers the clip).
fn clip_content_end_frame(clip: &EngineClip) -> Option<u64> {
    if clip.repeat {
        return None;
    }
    if clip.loop_anchor_frame.is_some() {
        return None;
    }
    if let Some(pcm) = clip.rendered_pcm.as_ref() {
        // Synthesized (pitch edit) clip: the render buffer is the content source.
        return Some((pcm.len() / 2) as u64);
    }
    let window = clip.src_end_frame.saturating_sub(clip.src_start_frame);
    if window == 0 {
        return Some(0);
    }
    let rate = if clip.playback_rate.is_finite() && clip.playback_rate > 0.0 {
        clip.playback_rate
    } else {
        1.0
    };
    // Mapping: src_frame = round((local + offset) * rate), content in src domain [0, window).
    // First out-of-range frame ~ window/rate - offset (+-1 frame is covered by the main loop's
    // hold). A negative offset (leading silence, snapshot convention) shifts the end by |offset|.
    let end = ((window as f64) / rate).floor() as u64;
    let offset = clip.local_src_offset_frames;
    Some(if offset >= 0 {
        end.saturating_sub(offset as u64)
    } else {
        end.saturating_add(offset.unsigned_abs())
    })
}

fn snapshot_has_pending_clip(snap: &EngineSnapshot, pos0: u64, pos1: u64) -> bool {
    snap.clips.iter().any(|clip| {
        // 0 gain is legal silence (preview can be raised from 0): it must not park the transport in
        // play_start_wait for "not rendered"; only clips that sound need waiting.
        if clip.gain == 0.0 || !clip.needs_synthesis || clip.rendered_pcm.is_some() {
            return false;
        }
        let clip_end = clip.start_frame.saturating_add(clip.length_frames);
        clip.start_frame < pos1 && clip_end > pos0
    })
}

fn render_snapshot_window(
    frames: usize,
    snap: &EngineSnapshot,
    pos0: u64,
    pos1: u64,
    scratch: &mut Vec<f32>,
    meter: Option<&mut TrackMeterScratch>,
) -> bool {
    render_snapshot_window_with_live(frames, snap, pos0, pos1, scratch, meter, None)
}

fn render_snapshot_window_with_live(
    frames: usize,
    snap: &EngineSnapshot,
    pos0: u64,
    pos1: u64,
    scratch: &mut Vec<f32>,
    meter: Option<&mut TrackMeterScratch>,
    live: Option<LiveGainPlayback<'_>>,
) -> bool {
    if scratch.len() == frames * 2 {
        scratch.fill(0.0);
    } else {
        scratch.clear();
        scratch.resize(frames * 2, 0.0);
    }

    if snapshot_has_pending_clip(snap, pos0, pos1) {
        return false;
    }

    mix_snapshot_clips_into_scratch_with_live(
        frames,
        snap,
        pos0,
        pos1,
        scratch.as_mut_slice(),
        meter,
        live,
    );
    // Preview only overlays the realtime mix; export / offline paths skip this function.
    hifishifter_kernel::midi_preview::mix_into_interleaved(
        scratch.as_mut_slice(),
        &snap.midi_preview,
        pos0,
        pos1,
        snap.sample_rate,
    );
    true
}
fn blend_snapshot_windows_in_place(
    current_and_out: &mut [f32],
    from: &[f32],
    fade_remaining_frames: usize,
    fade_total_frames: usize,
) {
    let total = fade_total_frames.max(1);
    let already_blended = total.saturating_sub(fade_remaining_frames);
    let frames = (current_and_out.len() / 2).min(from.len() / 2);

    for frame in 0..frames {
        let t = ((already_blended + frame + 1).min(total) as f32) / total as f32;
        let from_gain = 1.0 - t;
        let to_gain = t;
        let base = frame * 2;
        // Read and rewrite happen inside current_and_out
        current_and_out[base] = from[base] * from_gain + current_and_out[base] * to_gain;
        current_and_out[base + 1] =
            from[base + 1] * from_gain + current_and_out[base + 1] * to_gain;
    }
}

/// Remembers the last `ramp_frames` frames of a ready block, for the fade-out on freeze.
fn record_hold_tail(scratch: &[f32], hold: &mut Vec<f32>, ramp_frames: usize) {
    let frames = scratch.len() / 2;
    let n = frames.min(ramp_frames);
    hold.clear();
    hold.extend_from_slice(&scratch[(frames - n) * 2..]);
}

/// On freeze, ramps the previous block's tail linearly to 0 into this block (already zeroed).
/// If `hold` is shorter than the block, the ramp covers only the start and the rest stays silent.
fn apply_hold_tail_fade_out(scratch: &mut [f32], hold: &[f32], valid: bool) {
    if !valid {
        return;
    }
    let frames = scratch.len() / 2;
    let hold_frames = hold.len() / 2;
    let n = frames.min(hold_frames);
    if n == 0 {
        return;
    }
    // Take the **last** n frames of `hold` (closest to the freeze instant).
    let src_base = (hold_frames - n) * 2;
    for f in 0..n {
        let t = (f as f32 + 0.5) / n as f32;
        let g = 1.0 - t;
        let src = src_base + f * 2;
        scratch[f * 2] = hold[src] * g;
        scratch[f * 2 + 1] = hold[src + 1] * g;
    }
}

/// After a freeze, ramps this block from 0 to 1. `done` = frames done earlier, `total` = ramp
/// length; returns the updated `done`.
fn apply_resume_fade_in(scratch: &mut [f32], done: usize, total: usize) -> usize {
    if total == 0 {
        return 0;
    }
    let frames = scratch.len() / 2;
    let mut cursor = done;
    for f in 0..frames {
        let g = ((cursor + 1).min(total) as f32) / total as f32;
        scratch[f * 2] *= g;
        scratch[f * 2 + 1] *= g;
        cursor = cursor.saturating_add(1);
    }
    if cursor >= total {
        0
    } else {
        cursor
    }
}

fn advance_playback_position(
    frames: usize,
    is_playing: &AtomicBool,
    position_frames: &AtomicU64,
    duration_frames: &AtomicU64,
) {
    let pos0 = position_frames.load(Ordering::Relaxed);
    let new_pos = pos0.saturating_add(frames as u64);
    position_frames.store(new_pos, Ordering::Relaxed);

    let dur = duration_frames.load(Ordering::Relaxed);
    if dur > 0 && new_pos >= dur {
        is_playing.store(false, Ordering::Relaxed);
    }
}

/// Outcome of one callback block, consumed by the RT-side meter publish.
/// Blocks muted while waiting on a pending render carry zeroed peaks, so
/// publishing them keeps the meters at silence for the duration.
pub(crate) struct BlockRender {
    snapshot: Arc<EngineSnapshot>,
}

fn mix_into_scratch_stereo(
    frames: usize,
    snapshot: &Arc<ArcSwap<EngineSnapshot>>,
    live_gain: &Arc<ArcSwap<LiveGainFrame>>,
    live_ramp: &mut LiveGainRampState,
    is_playing: &AtomicBool,
    play_start_wait: &AtomicBool,
    position_frames: &AtomicU64,
    duration_frames: &AtomicU64,
    scratch: &mut Vec<f32>,
    scratch_fade_from: &mut Vec<f32>,
    transition: &mut SnapshotTransitionState,
    meter: &mut TrackMeterScratch,
    bus: &TrackMeterBus,
    metro: &MetronomeRt,
    metro_voices: &mut MetronomeVoices,
) -> Option<BlockRender> {
    if scratch.len() == frames * 2 {
        scratch.fill(0.0);
    } else {
        scratch.clear();
        scratch.resize(frames * 2, 0.0);
    }

    // Must be silent during diagnostics (see hifishifter_kernel::diagnostics_busy).
    // Zeros were already written by the fill/resize above; only advance the position (the clock
    // keeps running), through the same advance_playback_position or the position jumps afterwards.
    if hifishifter_kernel::diagnostics_busy::active() {
        if is_playing.load(Ordering::Relaxed) {
            advance_playback_position(frames, is_playing, position_frames, duration_frames);
        }
        return None;
    }

    if !is_playing.load(Ordering::Relaxed) {
        return None;
    }

    let snap = snapshot.load_full();
    let pos0 = position_frames.load(Ordering::Relaxed);
    let pos1 = pos0.saturating_add(frames as u64);

    let snap_ptr = Arc::as_ptr(&snap) as usize;
    let current_ptr = transition
        .current_snapshot
        .as_ref()
        .map(|current| Arc::as_ptr(current) as usize)
        .unwrap_or(0);
    if current_ptr != 0 && current_ptr != snap_ptr {
        transition.fade_from_snapshot = transition.current_snapshot.take();
        // Fade length comes from **time** (see `SNAPSHOT_XFADE_MS`), not a fixed frame count.
        transition.fade_total_frames = ms_to_frames(SNAPSHOT_XFADE_MS, snap.sample_rate);
        transition.fade_remaining_frames = transition.fade_total_frames;
    }
    transition.current_snapshot = Some(snap.clone());

    meter.reset(snap.track_ids.len());
    // A preview frame applies only while its snapshot is still current. Arc::ptr_eq is cheaper
    // than an id lookup and keeps old-gesture frames off a newer snapshot.
    let live_frame = live_gain.load_full();
    let live = if Arc::ptr_eq(&live_frame.snapshot, &snap) {
        Some(LiveGainPlayback {
            frame: &live_frame,
            ramp: live_ramp,
        })
    } else {
        None
    };
    let current_ready = render_snapshot_window_with_live(
        frames,
        &snap,
        pos0,
        pos1,
        scratch,
        Some(&mut *meter),
        live,
    );

    // -- wait in place for render (Case A + B unified) --
    // The engine snapshot is the single truth and this callback is a **pure function** of it:
    //   - window not ready (a covering Clip still renders) -> freeze: keep is_playing, do not
    //     advance, output silence, drop the xfade source, never play pre-edit stale content;
    //   - window ready -> advance and sound normally.
    // Releasing the wait needs no signal: the render thread publishes `RenderedClipsChanged`, the
    // worker swaps in a new snapshot, and the next audio block passes the check and plays.
    if !current_ready {
        play_start_wait.store(true, Ordering::Relaxed);
        transition.fade_from_snapshot = None;
        transition.fade_remaining_frames = 0;
        // Never hard-cut to digital silence: `scratch` is all zeros here, so returning directly is
        // a full-scale jump (a pop). Ramp the **tail of the previous block** to 0 over 5 ms first;
        // `apply_resume_fade_in` fades in symmetrically on resume. This is not stale playback:
        // only the last few ms are replayed, position does not advance, and the pre-edit
        // snapshot is never used.
        let ramp = ms_to_frames(WAIT_RAMP_MS, snap.sample_rate);
        apply_hold_tail_fade_out(scratch, &transition.hold_tail, transition.hold_valid);
        transition.hold_valid = false;
        transition.resume_total_frames = ramp;
        transition.resume_done_frames = 0;
        // stderr I/O must stay off the RT thread: report via the meter thread
        // (diagnostics only — the resume is driven by the render threads).
        bus.transport_wait_pos.store(pos0, Ordering::Relaxed);
        bus.pending_pos.store(pos0, Ordering::Relaxed);
        return Some(BlockRender { snapshot: snap });
    }
    play_start_wait.store(false, Ordering::Relaxed);

    // current_ready is always true here (an unready window froze above).

    if let Some(from_snapshot) = transition.fade_from_snapshot.as_ref() {
        let from_ready =
            render_snapshot_window(frames, from_snapshot, pos0, pos1, scratch_fade_from, None);
        if from_ready && transition.fade_remaining_frames > 0 {
            // Mix in place, no costly scratch.clone()
            blend_snapshot_windows_in_place(
                scratch.as_mut_slice(),
                scratch_fade_from.as_slice(),
                transition.fade_remaining_frames,
                transition.fade_total_frames,
            );
            transition.fade_remaining_frames =
                transition.fade_remaining_frames.saturating_sub(frames);
        }
        if !from_ready || transition.fade_remaining_frames == 0 {
            // fade-from not ready (stale content never sounds) or the crossfade is done: end the
            // transition, later blocks advance on the current snapshot.
            transition.fade_from_snapshot = None;
            transition.fade_remaining_frames = 0;
        }
    }

    // Resume fade-in after a freeze: must come **after** the crossfade, or it is pulled non-zero.
    if transition.resume_total_frames > 0 {
        let done = apply_resume_fade_in(
            scratch.as_mut_slice(),
            transition.resume_done_frames,
            transition.resume_total_frames,
        );
        transition.resume_done_frames = done;
        if done == 0 {
            // Ramp finished: clear the total, or the next block fades in from 0 again.
            transition.resume_total_frames = 0;
        }
    }

    // The metronome overlays with the sounding block: silent (not playing / frozen) blocks
    // returned early above.
    metro_voices.mix(scratch, metro, pos0, pos1, snap.sample_rate);

    // Remember this block's tail for the next freeze fade-out.
    record_hold_tail(
        scratch.as_slice(),
        &mut transition.hold_tail,
        ms_to_frames(WAIT_RAMP_MS, snap.sample_rate),
    );
    transition.hold_valid = true;

    // Last line of defence before output: sanitize NaN / +-Inf and clamp to [-1,1]. `clamp11`
    // uses `f32::clamp`, which returns NaN for NaN; one NaN leaking into the device buffer is a
    // full-scale pop (vocoder STFT/ISTFT and ONNX inference can produce NaN). Placed after mix and
    // metronome, covering all three output formats (f32/i16/u16).
    hifishifter_kernel::seam::sanitize_finite_in_place(scratch.as_mut_slice());

    advance_playback_position(frames, is_playing, position_frames, duration_frames);
    Some(BlockRender { snapshot: snap })
}

pub(crate) fn render_callback_f32(
    data: &mut [f32],
    out_channels: usize,
    snapshot: &Arc<ArcSwap<EngineSnapshot>>,
    live_gain: &Arc<ArcSwap<LiveGainFrame>>,
    live_ramp: &mut LiveGainRampState,
    is_playing: &AtomicBool,
    play_start_wait: &AtomicBool,
    position_frames: &AtomicU64,
    duration_frames: &AtomicU64,
    scratch: &mut Vec<f32>,
    scratch_fade_from: &mut Vec<f32>,
    transition: &mut SnapshotTransitionState,
    meter_scratch: &mut TrackMeterScratch,
    meter_bus: &TrackMeterBus,
    metro: &MetronomeRt,
    metro_voices: &mut MetronomeVoices,
) {
    let frames = if out_channels == 0 {
        0
    } else {
        data.len() / out_channels
    };
    if frames == 0 {
        return;
    }

    let was_playing = is_playing.load(Ordering::Relaxed);
    if !was_playing {
        data.fill(0.0);
        return;
    }

    let block = mix_into_scratch_stereo(
        frames,
        snapshot,
        live_gain,
        live_ramp,
        is_playing,
        play_start_wait,
        position_frames,
        duration_frames,
        scratch,
        scratch_fade_from,
        transition,
        &mut *meter_scratch,
        meter_bus,
        metro,
        metro_voices,
    );
    if let Some(block) = block.as_ref() {
        // Publish per-track peaks so meters always mirror the output. The
        // peaks were zeroed by reset() inside mix_into_scratch_stereo before
        // mixing, so a block muted while waiting on a pending render
        // publishes zeros here — do NOT reset again or real peaks are lost.
        meter_bus.publish_block(&meter_scratch.track_peaks, block.snapshot.track_ids.len());
    }

    for f in 0..frames {
        let l = clamp11(scratch[f * 2]);
        let r = clamp11(scratch[f * 2 + 1]);
        if out_channels == 1 {
            data[f] = (l + r) * 0.5;
        } else {
            let base = f * out_channels;
            data[base] = l;
            data[base + 1] = r;
            for ch in 2..out_channels {
                data[base + ch] = 0.0;
            }
        }
    }
}

pub(crate) fn render_callback_i16(
    data: &mut [i16],
    out_channels: usize,
    snapshot: &Arc<ArcSwap<EngineSnapshot>>,
    live_gain: &Arc<ArcSwap<LiveGainFrame>>,
    live_ramp: &mut LiveGainRampState,
    is_playing: &AtomicBool,
    play_start_wait: &AtomicBool,
    position_frames: &AtomicU64,
    duration_frames: &AtomicU64,
    scratch: &mut Vec<f32>,
    scratch_fade_from: &mut Vec<f32>,
    transition: &mut SnapshotTransitionState,
    meter_scratch: &mut TrackMeterScratch,
    meter_bus: &TrackMeterBus,
    metro: &MetronomeRt,
    metro_voices: &mut MetronomeVoices,
) {
    let frames = if out_channels == 0 {
        0
    } else {
        data.len() / out_channels
    };
    if frames == 0 {
        return;
    }

    if !is_playing.load(Ordering::Relaxed) {
        data.fill(0);
        return;
    }

    let block = mix_into_scratch_stereo(
        frames,
        snapshot,
        live_gain,
        live_ramp,
        is_playing,
        play_start_wait,
        position_frames,
        duration_frames,
        scratch,
        scratch_fade_from,
        transition,
        &mut *meter_scratch,
        meter_bus,
        metro,
        metro_voices,
    );
    if let Some(block) = block.as_ref() {
        // Publish per-track peaks so meters always mirror the output. The
        // peaks were zeroed by reset() inside mix_into_scratch_stereo before
        // mixing, so a block muted while waiting on a pending render
        // publishes zeros here — do NOT reset again or real peaks are lost.
        meter_bus.publish_block(&meter_scratch.track_peaks, block.snapshot.track_ids.len());
    }

    for f in 0..frames {
        let l = clamp11(scratch[f * 2]);
        let r = clamp11(scratch[f * 2 + 1]);
        if out_channels == 1 {
            let v = clamp11((l + r) * 0.5);
            data[f] = (v * i16::MAX as f32).round() as i16;
        } else {
            let base = f * out_channels;
            data[base] = (l * i16::MAX as f32).round() as i16;
            data[base + 1] = (r * i16::MAX as f32).round() as i16;
            for ch in 2..out_channels {
                data[base + ch] = 0;
            }
        }
    }
}

pub(crate) fn render_callback_u16(
    data: &mut [u16],
    out_channels: usize,
    snapshot: &Arc<ArcSwap<EngineSnapshot>>,
    live_gain: &Arc<ArcSwap<LiveGainFrame>>,
    live_ramp: &mut LiveGainRampState,
    is_playing: &AtomicBool,
    play_start_wait: &AtomicBool,
    position_frames: &AtomicU64,
    duration_frames: &AtomicU64,
    scratch: &mut Vec<f32>,
    scratch_fade_from: &mut Vec<f32>,
    transition: &mut SnapshotTransitionState,
    meter_scratch: &mut TrackMeterScratch,
    meter_bus: &TrackMeterBus,
    metro: &MetronomeRt,
    metro_voices: &mut MetronomeVoices,
) {
    let frames = if out_channels == 0 {
        0
    } else {
        data.len() / out_channels
    };
    if frames == 0 {
        return;
    }

    if !is_playing.load(Ordering::Relaxed) {
        // Same constant as the normal silence path (32768); u16::MAX/2 would give a 1 LSB step.
        data.fill(U16_SILENCE);
        return;
    }

    let block = mix_into_scratch_stereo(
        frames,
        snapshot,
        live_gain,
        live_ramp,
        is_playing,
        play_start_wait,
        position_frames,
        duration_frames,
        scratch,
        scratch_fade_from,
        transition,
        &mut *meter_scratch,
        meter_bus,
        metro,
        metro_voices,
    );
    if let Some(block) = block.as_ref() {
        // Publish per-track peaks so meters always mirror the output. The
        // peaks were zeroed by reset() inside mix_into_scratch_stereo before
        // mixing, so a block muted while waiting on a pending render
        // publishes zeros here — do NOT reset again or real peaks are lost.
        meter_bus.publish_block(&meter_scratch.track_peaks, block.snapshot.track_ids.len());
    }

    for f in 0..frames {
        let l = clamp11(scratch[f * 2]);
        let r = clamp11(scratch[f * 2 + 1]);
        if out_channels == 1 {
            let v = clamp11((l + r) * 0.5);
            data[f] = f32_to_u16(v);
        } else {
            let base = f * out_channels;
            data[base] = f32_to_u16(l);
            data[base + 1] = f32_to_u16(r);
            for ch in 2..out_channels {
                data[base + ch] = U16_SILENCE;
            }
        }
    }
}

#[cfg(test)]
mod tests;
