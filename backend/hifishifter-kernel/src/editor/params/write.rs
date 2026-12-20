//! Parameter writes: frame writes, static values and stretch-linked curves.

use super::defaults::{
    parse_child_pitch_offset_param, resolve_param_reference_value_with_timeline,
    ChildPitchOffsetParamMode, CHILD_FORMANT_OFFSET_CENTS_RANGE,
};
use crate::editor::{ParamEditIntent, ParamHost};
use crate::sync::MutexExt;

pub(super) fn invalidate_rendered_clip_caches_for_child_track(
    timeline: &crate::state::TimelineState,
    child_track_id: &str,
) {
    let clip_ids: Vec<String> = timeline
        .clips
        .iter()
        .filter(|clip| clip.track_id == child_track_id)
        .map(|clip| clip.id.clone())
        .collect();

    if clip_ids.is_empty() {
        return;
    }

    {
        let mut cache = crate::synth_clip_cache::global_rendered_clip_cache().lock_or_recover();
        for clip_id in &clip_ids {
            cache.invalidate(clip_id);
        }
    }
    {
        let mut noise_cache =
            crate::synth_clip_cache::global_breath_noise_cache().lock_or_recover();
        for clip_id in &clip_ids {
            noise_cache.invalidate(clip_id);
        }
    }
    for clip_id in &clip_ids {
        crate::synth_clip_cache::remove_pending_rendered_key(clip_id);
    }
}

/// Writes parameter frames (legacy app entry; the explicit-bitmap entry is below).
pub fn set_param_frames(
    state: &impl ParamHost,
    track_id: String,
    param: String,
    start_frame: u32,
    values: Vec<f32>,
    checkpoint: Option<bool>,
) -> serde_json::Value {
    set_param_frames_with_present(
        state,
        track_id,
        param,
        start_frame,
        values,
        None,
        checkpoint,
    )
}

/// Writes parameter frames: `present` is the explicit edit bitmap; the plugin authority path
/// honors only it and never diffs whole arrays.
pub fn set_param_frames_with_present(
    state: &impl ParamHost,
    track_id: String,
    param: String,
    start_frame: u32,
    values: Vec<f32>,
    present: Option<Vec<bool>>,
    checkpoint: Option<bool>,
) -> serde_json::Value {
    let do_checkpoint = checkpoint.unwrap_or(true);
    if let Some(result) = state.write_authority_frames(
        &track_id,
        &param,
        start_frame,
        &values,
        present.as_deref(),
        do_checkpoint,
    ) {
        return match result {
            Ok(value) => value,
            Err(error) => serde_json::json!({"ok": false, "error": error}),
        };
    }
    set_param_frames_legacy_body(
        state,
        track_id,
        param,
        start_frame,
        values,
        present.as_deref(),
        checkpoint,
    )
}

/// Array-write body of the legacy app; the plugin authority path has already returned before it.
fn set_param_frames_legacy_body(
    state: &impl ParamHost,
    track_id: String,
    param: String,
    start_frame: u32,
    values: Vec<f32>,
    present: Option<&[bool]>,
    checkpoint: Option<bool>,
) -> serde_json::Value {
    let mut tl = state.timeline().lock_or_recover();
    let do_checkpoint = checkpoint.unwrap_or(true);
    if do_checkpoint {
        state.checkpoint_timeline(&tl, crate::state::HistoryOp::ParamCurve);
    }

    let Some(root) = tl.resolve_root_track_id(&track_id) else {
        return serde_json::json!({"ok": false});
    };
    tl.ensure_params_for_root(&root);
    let kind = tl
        .tracks
        .iter()
        .find(|track| track.id == root)
        .map(|track| crate::state::SynthPipelineKind::from_track_algo(&track.pitch_analysis_algo))
        .unwrap_or(crate::state::SynthPipelineKind::WorldVocoder);
    let param_reference_value = resolve_param_reference_value_with_timeline(&tl, kind, &param);

    let Some(entry) = tl.params_by_root_track.get_mut(&root) else {
        return serde_json::json!({"ok": false, "error": "params missing"});
    };

    // For extra_curves we need separate handling; batch into known vs extra below.
    let is_extra_curve = !matches!(param.as_str(), "pitch" | "tension");
    if is_extra_curve {
        // Ensure the curve vector exists and is long enough.
        let curve = entry
            .extra_curves
            .entry(param.clone())
            .or_insert_with(Vec::new);
        let needed = start_frame as usize + values.len();
        let default_value = param_reference_value;
        if curve.len() < needed {
            curve.resize(needed, default_value);
        }
    }

    let dst = match param.as_str() {
        "pitch" => &mut entry.pitch_edit,
        "tension" => &mut entry.tension_edit,
        _ => {
            // Invariant: the ensure above guarantees extra_curves[&param] exists.
            entry
                .extra_curves
                .get_mut(&param)
                .expect("invariant: the extra-curves entry was ensured above")
        }
    };

    let debug = crate::log_policy::probes_enabled();
    let extra_curve_default = if is_extra_curve {
        param_reference_value
    } else {
        0.0
    };

    let start = start_frame as usize;
    let mut written = 0usize;
    let mut non_finite = 0usize;
    let mut clamped = 0usize;
    let mut min_v = f32::INFINITY;
    let mut max_v = f32::NEG_INFINITY;
    let mut max_delta = 0.0f32;
    let mut prev_v: Option<f32> = None;
    for (i, v) in values.into_iter().enumerate() {
        let idx = start.saturating_add(i);
        if idx >= dst.len() {
            break;
        }

        let present_frame = present.is_none_or(|mask| mask.get(i).copied().unwrap_or(false));
        let mut v = if !present_frame {
            // present=false means "no user target on this frame": pitch/tension return to 0,
            // dyn / extra return to their default sentinels. Never materialize old values or
            // baseline.
            if is_extra_curve {
                if param == "dyn" {
                    crate::renderer::common_params::DYN_FOLLOW_ORIG
                } else {
                    extra_curve_default
                }
            } else {
                0.0
            }
        } else if v.is_finite() {
            v
        } else {
            non_finite += 1;
            if is_extra_curve {
                extra_curve_default
            } else {
                0.0
            }
        };

        if let Some(spec) = parse_child_pitch_offset_param(&param) {
            if matches!(spec.mode, ChildPitchOffsetParamMode::Formant) {
                let vv = v.clamp(
                    CHILD_FORMANT_OFFSET_CENTS_RANGE.0,
                    CHILD_FORMANT_OFFSET_CENTS_RANGE.1,
                );
                if vv != v {
                    clamped += 1;
                }
                v = vv;
            }
        }

        match param.as_str() {
            "pitch" => {
                // MIDI pitch. Keep 0 as "unset"; otherwise clamp into a reasonable range.
                if v != 0.0 {
                    let vv = v.clamp(1.0, 127.0);
                    if vv != v {
                        clamped += 1;
                    }
                    v = vv;
                }
            }
            "tension" => {
                // Tension is a UI parameter in [-100, 100].
                let vv = v.clamp(-100.0, 100.0);
                if vv != v {
                    clamped += 1;
                }
                v = vv;
            }
            "volume" | "hifigan_volume" => {
                // Volume: multiplicative gain clamped to the descriptor range 0..2 (+-6 dB);
                // negative values are meaningless and clamp to 0 (full mute).
                let vv = v.clamp(0.0, 2.0);
                if vv != v {
                    clamped += 1;
                }
                v = vv;
            }
            "dyn" => {
                // Dyn: a positive value is the target level (0..1 ratio, see the range notes of
                // common_params::DYN_PARAM); any negative value converges to the "follow
                // original" sentinel (the frontend must not write intermediate values like -0.7).
                // The upper bound must match the descriptor range (0..1) exactly: the write path
                // once clamped to 2.0 on its own, so the frontend could draw targets above 1.0
                // while descriptor, conversion and axis all use 0..1. The descriptor is the only
                // source of the bound; read it from there.
                let vv = if v < 0.0 {
                    crate::renderer::common_params::DYN_FOLLOW_ORIG
                } else {
                    v.clamp(0.0, crate::renderer::common_params::DYN_VALUE_MAX)
                };
                if vv != v {
                    clamped += 1;
                }
                v = vv;
            }
            _ => {}
        }

        min_v = min_v.min(v);
        max_v = max_v.max(v);
        if let Some(p) = prev_v {
            max_delta = max_delta.max((v - p).abs());
        }
        prev_v = Some(v);

        dst[idx] = v;
        written += 1;
    }

    if debug {
        // This helps diagnose whether the frontend is sending invalid / extreme curves.
        log::warn!(
            "set_param_frames(param={param}, start_frame={start_frame}, len={}): non_finite={non_finite} clamped={clamped} min={min_v:.3} max={max_v:.3} max_delta={max_delta:.3}",
            written
        );
    }

    if param == "pitch" {
        entry.pitch_edit_user_modified = entry.pitch_edit.iter().any(|value| *value > 0.0);
    }

    // checkpoint only decides undo; chunk tails / async smoothing must re-mark dirty inside the
    // lock.
    state.mark_dirty();

    // Writing dyn may have just satisfied the baseline's assembly precondition (first dyn line):
    // trigger assembly/scheduling so the user hears the right result, not the 1.0 placeholder.
    let dyn_touched = param == "dyn";
    let root_for_dyn = root.clone();

    if let Some(spec) = parse_child_pitch_offset_param(&param) {
        invalidate_rendered_clip_caches_for_child_track(&tl, spec.track_id);
    }

    state.note_param_edit(ParamEditIntent::SetFrames {
        track_id: root.clone(),
        param: param.clone(),
        start_frame: start_frame as usize,
        frame_count: written,
    });
    // Ensure realtime playback reflects edits immediately.
    state.publish_timeline(tl.clone());

    // Release the timeline lock above before calling the path below, which locks AGAIN.
    // `std::sync::Mutex` is not reentrant: `entry` borrows from `tl`, so the guard lives until
    // return, and `maybe_schedule_dyn_orig` takes `state.timeline().lock()` internally. Calling it
    // while holding the guard would self-deadlock (the user sees "crash after drawing a dyn line").
    // That is why it is called outside the lock rather than passing root in.
    drop(tl);

    if dyn_touched {
        let _ = crate::pitch_analysis::maybe_schedule_dyn_orig(
            state.timeline(),
            &root_for_dyn,
            crate::gain::GainScope::AppOwned,
        );
    }

    serde_json::json!({"ok": true})
}

/// Writes track static parameters; merged undo does not cancel the dirty accounting of this write.
pub fn set_static_param(
    state: &impl ParamHost,
    track_id: String,
    param: String,
    value: f64,
    checkpoint: Option<bool>,
) -> serde_json::Value {
    let mut tl = state.timeline().lock_or_recover();
    let do_checkpoint = checkpoint.unwrap_or(true);
    if do_checkpoint {
        state.checkpoint_timeline(&tl, crate::state::HistoryOp::ParamStatic);
    }

    let Some(root) = tl.resolve_root_track_id(&track_id) else {
        return serde_json::json!({"ok": false});
    };
    tl.ensure_params_for_root(&root);

    let Some(entry) = tl.params_by_root_track.get_mut(&root) else {
        return serde_json::json!({"ok": false, "error": "params missing"});
    };

    entry.extra_params.insert(param, value);
    state.mark_dirty();
    state.publish_timeline(tl.clone());

    serde_json::json!({"ok": true})
}

/// "Lock parameter line": after a clip stretch, maps the parameter curves of the old range onto
/// the new range in one backend pass (pitch when user-edited, tension, and every existing
/// automation curve regardless of UI activation). By default it creates no separate undo
/// checkpoint: the curve mapping merges with the clip geometry change into one undo step; the
/// standalone checkpoint switch does not affect dirty accounting after a successful mapping.
pub fn stretch_track_linked_params(
    state: &impl ParamHost,
    track_id: String,
    mappings: Vec<crate::state::StretchLinkedRangeSec>,
    checkpoint: Option<bool>,
) -> serde_json::Value {
    let mut tl = state.timeline().lock_or_recover();
    if checkpoint.unwrap_or(false) {
        state.checkpoint_timeline(&tl, crate::state::HistoryOp::ParamStretch);
    }

    let Some(root) = tl.resolve_root_track_id(&track_id) else {
        return serde_json::json!({"ok": false});
    };
    tl.stretch_linked_params_in_root_range(&root, &mappings);
    state.mark_dirty();

    // Ensure realtime playback reflects edits immediately.
    state.publish_timeline(tl.clone());

    serde_json::json!({"ok": true})
}
