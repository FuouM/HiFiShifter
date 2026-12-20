//! Parameter restore: back to original or default values.

use super::defaults::{
    parse_child_pitch_offset_param, resolve_param_reference_value_with_timeline,
};
use super::write::invalidate_rendered_clip_caches_for_child_track;
use crate::editor::{ParamEditIntent, ParamHost};
use crate::sync::MutexExt;

/// Restores parameters to original or default values; a non-checkpoint tail also keeps the
/// in-lock ordering with the commit that clears dirty.
pub fn restore_param_frames(
    state: &impl ParamHost,
    track_id: String,
    param: String,
    start_frame: u32,
    frame_count: u32,
    checkpoint: Option<bool>,
) -> serde_json::Value {
    let do_checkpoint = checkpoint.unwrap_or(true);
    if let Some(result) =
        state.restore_authority_frames(&track_id, &param, start_frame, frame_count, do_checkpoint)
    {
        return match result {
            Ok(value) => value,
            Err(error) => serde_json::json!({"ok": false, "error": error}),
        };
    }
    let mut tl = state.timeline().lock_or_recover();
    let do_checkpoint = checkpoint.unwrap_or(true);
    if do_checkpoint {
        state.checkpoint_timeline(&tl, crate::state::HistoryOp::ParamRestore);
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

    let start = start_frame as usize;
    let count = (frame_count as usize).max(1);

    match param.as_str() {
        "pitch" => {
            // Without an original value there is nothing to initialize to: writing 0 would zero
            // the whole line. Keep the current value until the baseline arrives.
            if entry.pitch_orig.is_empty() {
                return serde_json::json!({"ok": true, "pending": true});
            }
            for i in 0..count {
                let idx = start.saturating_add(i);
                if idx >= entry.pitch_edit.len() {
                    break;
                }
                // "Initialize" = drop the explicit target, back to the 0 sentinel; readers fall
                // back to pitch_orig instead of writing baseline values into the edit layer.
                entry.pitch_edit[idx] = 0.0;
            }
            entry.pitch_edit_user_modified = entry.pitch_edit.iter().any(|value| *value > 0.0);
        }
        "tension" => {
            let reference_value = param_reference_value;
            for i in 0..count {
                let idx = start.saturating_add(i);
                if idx >= entry.tension_edit.len() {
                    break;
                }
                entry.tension_edit[idx] = reference_value;
            }
        }
        "dyn" => {
            // "Initialize" for dyn = back to the original (write the sentinel), not the descriptor
            // default 1.0, which would flatten to the reference level (a big loudness jump).
            let follow = crate::renderer::common_params::DYN_FOLLOW_ORIG;
            if let Some(curve) = entry.extra_curves.get_mut("dyn") {
                for i in 0..count {
                    let idx = start.saturating_add(i);
                    if idx >= curve.len() {
                        break;
                    }
                    curve[idx] = follow;
                }
            }
        }
        _ => {
            let default_value = param_reference_value;
            if let Some(curve) = entry.extra_curves.get_mut(&param) {
                for i in 0..count {
                    let idx = start.saturating_add(i);
                    if idx >= curve.len() {
                        break;
                    }
                    curve[idx] = default_value;
                }
            }
        }
    }

    if let Some(spec) = parse_child_pitch_offset_param(&param) {
        invalidate_rendered_clip_caches_for_child_track(&tl, spec.track_id);
    }

    state.note_param_edit(ParamEditIntent::RestoreFrames {
        track_id: root.clone(),
        param: param.clone(),
        start_frame: start_frame as usize,
        frame_count: frame_count as usize,
    });
    // Ensure realtime playback reflects edits immediately.
    state.publish_timeline(tl.clone());

    // A non-checkpoint restore may land after the ARA success response; do not reuse a cleared
    // dirty.
    state.mark_dirty();
    serde_json::json!({"ok": true})
}
