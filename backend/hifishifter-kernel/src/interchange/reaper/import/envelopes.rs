//! REAPER envelope matching and sampling, and the frame accumulators that promote take and
//! ENVSEG envelopes into track curves.

use super::*;

// ─── envelope type matching and sampling ───

pub(crate) const PITCH_ENV_TYPES: &[&str] = &["PITCHENV"];
pub(crate) const VOL_ENV_TYPES: &[&str] = &["VOLENV", "VOLENV2"];
pub(crate) const PAN_ENV_TYPES: &[&str] = &["PANENV", "PANENV2"];
pub(crate) const MUTE_ENV_TYPES: &[&str] = &["MUTEENV", "MUTEENV2"];

/// Curve key: mute gate (internal key, multiplied into volume at build time, then stripped).
pub(super) const MUTE_GATE_KEY: &str = "@mute_gate";

pub(super) fn env_type_matches(env_type: &str, kinds: &[&str]) -> bool {
    kinds.iter().any(|k| env_type.eq_ignore_ascii_case(k))
}

/// `ACT` first-value check (default 1 = active; clipboard ENVSEG segments often lack an ACT line).
pub(super) fn envelope_is_active(env: &ReaperEnvelope) -> bool {
    env.act.first().copied().unwrap_or(1) != 0
}

/// Finds the first envelope that is type-matching + active + has points. Only exact type aliases
/// match (ENVSEG is a clipboard segment block name, not a pitch envelope).
pub(super) fn find_active_envelope<'a>(
    envs: &'a [ReaperEnvelope],
    kinds: &[&str],
) -> Option<&'a ReaperEnvelope> {
    envs.iter().find(|env| {
        env_type_matches(&env.env_type, kinds) && envelope_is_active(env) && !env.points.is_empty()
    })
}

/// Preprocesses envelope PT lines into (position, value, shape) triples sorted by position.
pub(crate) fn reaper_env_points(env: &ReaperEnvelope) -> Vec<(f64, f64, i32)> {
    let mut points: Vec<(f64, f64, i32)> = env
        .points
        .iter()
        .filter(|pt| pt.len() >= 2)
        .filter(|pt| pt[0].is_finite() && pt[1].is_finite())
        .map(|pt| (pt[0], pt[1], pt.get(2).copied().unwrap_or(0.0) as i32))
        .collect();
    points.sort_by(|a, b| a.0.total_cmp(&b.0));
    points
}

/// Pan envelope points: generic reaper_env_points first, then the sign is flipped at the REAPER
/// boundary. Pan only; volume / MUTE envelopes must not pass here.
pub(super) fn reaper_pan_env_points(env: &ReaperEnvelope) -> Vec<(f64, f64, i32)> {
    reaper_env_points(env)
        .into_iter()
        .map(|(t, v, s)| (t, crate::interchange::reaper::pan::reaper_pan_to_hifi(v), s))
        .collect()
}

/// REAPER envelope sampling: shape=1 (square) holds as steps, other shapes are linear
/// approximations; before the first / after the last point REAPER hold semantics continue the
/// first/last value. Boundary: segments are `pos <= t`, so a t exactly on a point takes its value.
pub(crate) fn sample_reaper_envelope(points: &[(f64, f64, i32)], t: f64) -> Option<f64> {
    if points.is_empty() {
        return None;
    }
    let idx = points.partition_point(|p| p.0 <= t);
    if idx == 0 {
        return Some(points[0].1);
    }
    if idx == points.len() {
        return Some(points[points.len() - 1].1);
    }
    let (t0, v0, shape0) = points[idx - 1];
    let (t1, v1, _) = points[idx];
    if shape0 == 1 || (t1 - t0).abs() < 1e-12 {
        return Some(v0);
    }
    let frac = ((t - t0) / (t1 - t0)).clamp(0.0, 1.0);
    Some(v0 + (v1 - v0) * frac)
}

// ─── curve frame accumulator ───

#[derive(Default, Clone, Copy)]
pub(crate) struct CurveFrameAccumulator {
    pub(crate) sum: f64,
    pub(crate) weight: f64,
}

pub(super) type CurveAccum = BTreeMap<String, Vec<CurveFrameAccumulator>>;

/// Overwrites the accumulator frames with the envelope samples in [start_sec, end_sec]
/// (weight=1). Priority: track envelopes / ENVSEG segments overwrite take promotion data.
pub(super) fn overwrite_accum_span(
    accum: &mut CurveAccum,
    key: &str,
    points: &[(f64, f64, i32)],
    span_start_sec: f64,
    span_end_sec: f64,
    // Offset of point coordinates to sampling time (0: track envelopes; segment start: ENVSEG)
    env_time_origin: f64,
) {
    if points.is_empty() || span_end_sec <= span_start_sec {
        return;
    }
    let start_frame = clamp_import_frame(span_start_sec);
    let end_frame =
        ((span_end_sec / FRAME_PERIOD).ceil().max(0.0) as usize).min(MAX_IMPORT_FRAME_IDX);
    let entry = accum.entry(key.to_string()).or_default();
    for frame_idx in start_frame..=end_frame {
        let t = frame_idx as f64 * FRAME_PERIOD;
        if t < span_start_sec || t > span_end_sec {
            continue;
        }
        let Some(value) = sample_reaper_envelope(points, t - env_time_origin) else {
            continue;
        };
        if !value.is_finite() {
            continue;
        }
        if frame_idx >= entry.len() {
            entry.resize(frame_idx + 1, CurveFrameAccumulator::default());
        }
        entry[frame_idx] = CurveFrameAccumulator {
            sum: value,
            weight: 1.0,
        };
    }
}

// ─── take envelope promotion writes ───

/// Writes the active take's envelopes into the frame accumulators (pitch offset + volume/pan/mute
/// gate). Mapping u = (t - item_start) x take_rate (global affine, independent of stretch
/// segments); pitch = static offset + PITCHENV sample (semitones, additive).
pub(super) fn write_take_envelope_frames(
    pitch_accum: &mut Vec<PitchFrameAccumulator>,
    curves_accum: &mut CurveAccum,
    item_start_tl: f64,
    item_length_tl: f64,
    take_rate: f64,
    static_pitch_semitones: f64,
    pitch_env: Option<&ReaperEnvelope>,
    vol_env: Option<&ReaperEnvelope>,
    pan_env: Option<&ReaperEnvelope>,
    mute_env: Option<&ReaperEnvelope>,
) {
    let item_end_tl = item_start_tl + item_length_tl.max(0.0);
    let has_pitch_shift = static_pitch_semitones.abs() > 1e-6;
    let pitch_points = pitch_env.map(reaper_env_points);
    let has_pitch_env = pitch_points.as_ref().is_some_and(|p| !p.is_empty());

    if has_pitch_shift || has_pitch_env {
        let static_semitones = static_pitch_semitones;
        for (frame_idx, entry) in pitch_frame_span(pitch_accum, item_start_tl, item_end_tl) {
            let t = frame_idx as f64 * FRAME_PERIOD;
            let time_in_item = t - item_start_tl;
            if time_in_item < 0.0 || time_in_item > item_length_tl.max(0.0) {
                continue;
            }
            let u = item_time_to_take_env_u(time_in_item, take_rate);
            let mut offset = static_semitones;
            if let Some(points) = pitch_points.as_ref() {
                if let Some(v) = sample_reaper_envelope(points, u) {
                    offset += v;
                }
            }
            entry.sum += offset;
            entry.weight += 1.0;
        }
    }

    let (vol_points, pan_points, gate_points) = (
        vol_env.map(reaper_env_points),
        pan_env.map(reaper_pan_env_points),
        mute_env.map(reaper_env_points),
    );
    if let Some(points) = vol_points.as_ref().filter(|p| !p.is_empty()) {
        accumulate_take_env(
            accum_for(curves_accum, "volume"),
            points,
            item_start_tl,
            item_end_tl,
            take_rate,
        );
    }
    if let Some(points) = pan_points.as_ref().filter(|p| !p.is_empty()) {
        accumulate_take_env(
            accum_for(curves_accum, "pan"),
            points,
            item_start_tl,
            item_end_tl,
            take_rate,
        );
    }
    if let Some(points) = gate_points.as_ref().filter(|p| !p.is_empty()) {
        accumulate_take_env(
            accum_for(curves_accum, MUTE_GATE_KEY),
            points,
            item_start_tl,
            item_end_tl,
            take_rate,
        );
    }
}

/// Iterates the frames covered by [start, end] (grows automatically), yielding (frame index,
/// mutable slot). Iterates the target sub-slice directly: filtering the whole accumulator per
/// item was O(items x project frames).
pub(super) fn pitch_frame_span<'a>(
    accum: &'a mut Vec<PitchFrameAccumulator>,
    start_sec: f64,
    end_sec: f64,
) -> impl Iterator<Item = (usize, &'a mut PitchFrameAccumulator)> + 'a {
    let start_frame = clamp_import_frame(start_sec);
    let end_frame = ((end_sec / FRAME_PERIOD).ceil().max(0.0) as usize).min(MAX_IMPORT_FRAME_IDX);
    let end_frame = end_frame.max(start_frame);
    if end_frame >= accum.len() {
        accum.resize(end_frame + 1, PitchFrameAccumulator::default());
    }
    accum[start_frame..=end_frame]
        .iter_mut()
        .enumerate()
        .map(move |(i, slot)| (i + start_frame, slot))
}

/// Accumulates take envelopes into frames by the u-t mapping (value = envelope sample at u).
pub(super) fn accumulate_take_env(
    entry: &mut Vec<CurveFrameAccumulator>,
    points: &[(f64, f64, i32)],
    item_start_tl: f64,
    item_end_tl: f64,
    take_rate: f64,
) {
    let start_frame = clamp_import_frame(item_start_tl);
    let end_frame =
        ((item_end_tl / FRAME_PERIOD).ceil().max(0.0) as usize).min(MAX_IMPORT_FRAME_IDX);
    for frame_idx in start_frame..=end_frame {
        let t = frame_idx as f64 * FRAME_PERIOD;
        let time_in_item = t - item_start_tl;
        if time_in_item < 0.0
            || (item_end_tl > item_start_tl && time_in_item > item_end_tl - item_start_tl)
        {
            continue;
        }
        let u = item_time_to_take_env_u(time_in_item, take_rate);
        let Some(value) = sample_reaper_envelope(points, u) else {
            continue;
        };
        if !value.is_finite() {
            continue;
        }
        if frame_idx >= entry.len() {
            entry.resize(frame_idx + 1, CurveFrameAccumulator::default());
        }
        let slot = &mut entry[frame_idx];
        slot.sum += value;
        slot.weight += 1.0;
    }
}

pub(super) fn accum_for<'a>(
    accum: &'a mut CurveAccum,
    key: &str,
) -> &'a mut Vec<CurveFrameAccumulator> {
    accum.entry(key.to_string()).or_default()
}

/// Builds `extra_curves` from the accumulator (mute gate multiplied in; all-default pruned).
pub(crate) fn build_extra_curves_from_accum(
    curves_accum: &CurveAccum,
    total_frames: usize,
) -> BTreeMap<String, Vec<f32>> {
    let mut out = BTreeMap::new();
    let vol = curves_accum.get("volume");
    let gate = curves_accum.get(MUTE_GATE_KEY);
    let has_vol = vol.is_some_and(|v| v.iter().any(|a| a.weight > 0.0));
    let has_gate = gate.is_some_and(|v| v.iter().any(|a| a.weight > 0.0));
    if has_vol || has_gate {
        let mut curve = Vec::with_capacity(total_frames);
        let mut non_default = false;
        for idx in 0..total_frames {
            let mut value = 1.0f64;
            if has_vol {
                if let Some(slot) = vol.and_then(|v| v.get(idx)) {
                    if slot.weight > 0.0 {
                        value = slot.sum / slot.weight;
                    }
                }
            }
            if has_gate {
                if let Some(slot) = gate.and_then(|g| g.get(idx)) {
                    if slot.weight > 0.0 {
                        value *= (slot.sum / slot.weight).clamp(0.0, 1.0);
                    }
                }
            }
            let value = gain::clamp_gain(value as f32);
            if (value - 1.0).abs() > 1e-6 {
                non_default = true;
            }
            curve.push(value);
        }
        if non_default {
            out.insert("volume".to_string(), curve);
        }
    }
    if let Some(pan) = curves_accum.get("pan") {
        if pan.iter().any(|a| a.weight > 0.0) {
            let mut curve = Vec::with_capacity(total_frames);
            let mut non_default = false;
            for idx in 0..total_frames {
                let value = match pan.get(idx) {
                    Some(slot) if slot.weight > 0.0 => (slot.sum / slot.weight) as f32,
                    _ => 0.0,
                };
                let value = value.clamp(-1.0, 1.0);
                if value.abs() > 1e-6 {
                    non_default = true;
                }
                curve.push(value);
            }
            if non_default {
                out.insert("pan".to_string(), curve);
            }
        }
    }
    out
}
