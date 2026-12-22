//! Timeline slimming applied before a project is saved.

use super::paths::prepare_source_paths_for_save;
use crate::state::TimelineState;
use std::path::Path;

fn curve_is_all_zero(curve: &[f32]) -> bool {
    curve.iter().all(|value| *value == 0.0)
}

/// Slimming before saving: base/semantic parameters are serialized as is; pure cache/derived
/// data (`waveform_preview`, the redundant `pitch_edit` / `pitch_orig` copy, `tension_orig`,
/// all-zero curves, `project_scale_notes`) is emptied but the fields stay (old versions need
/// them) and are regenerated later.
pub fn prepare_timeline_for_project_save(
    mut tl: TimelineState,
    project_path: &Path,
) -> TimelineState {
    tl.sync_clip_takes_from_flat();
    for clip in &mut tl.clips {
        for take in &mut clip.takes {
            // Write the authoritative MIDI content as a mirror older versions can read (a plain
            // MIDI Take mirrors as empty, not as a wrong pitch override).
            take.normalize_midi_take();
            take.waveform_preview = None;
            // Ensure the saved project carries the content fingerprint: old projects without one
            // get it computed once from disk (None when the file is missing).
            if take.source_file_fingerprint.is_none() {
                if let Some(source_path) = take.source_path.as_deref().map(str::trim) {
                    if !source_path.is_empty() {
                        take.source_file_fingerprint =
                            crate::audio_utils::compute_file_fingerprint(Path::new(source_path));
                    }
                }
            }
        }
        let active_take = clip
            .active_take_id
            .as_deref()
            .and_then(|id| clip.takes.iter().find(|t| t.id == id))
            .or_else(|| clip.takes.first())
            .cloned();
        if let Some(take) = active_take {
            take.apply_to_clip(clip);
        }
        // Base media information (duration_*, source_sample_rate) is always serialized.
        if let Some(curves) = clip.extra_curves.as_mut() {
            curves.retain(|_, curve| !curve.is_empty());
            if curves.is_empty() {
                clip.extra_curves = None;
            }
        }
        if let Some(params) = clip.extra_params.as_mut() {
            if params.is_empty() {
                clip.extra_params = None;
            }
        }
    }

    for params in tl.params_by_root_track.values_mut() {
        // The derived view is not authoritative: clear it before saving.
        params.param_block_view = None;
        if params.pitch_edit_user_modified {
            // orig is the baseline of unedited frames and is kept; an all-zero orig is omitted.
            if curve_is_all_zero(&params.pitch_orig) {
                params.pitch_orig.clear();
            }
            if curve_is_all_zero(&params.pitch_edit) {
                params.pitch_edit.clear();
            }
        } else {
            // Unedited, pitch_edit is just a synced copy of pitch_orig; persisting one is enough.
            params.pitch_edit.clear();
            if curve_is_all_zero(&params.pitch_orig) {
                params.pitch_orig.clear();
            }
        }

        // tension_orig is never read by rendering; always omitted on save.
        params.tension_orig.clear();
        if curve_is_all_zero(&params.tension_edit) {
            params.tension_edit.clear();
        }

        // An empty curve and a missing key mean the same (the parameter default).
        params.extra_curves.retain(|_, curve| !curve.is_empty());
    }
    // A root-track parameter record with no user data after slimming is deleted; opening a
    // project recreates it on demand with ensure_params_for_root.
    tl.params_by_root_track
        .retain(|_, params| !params.is_empty_project_data());

    // project_scale_notes is a derived cache of base_scale / custom_scale / tempo map and is
    // recomputed on open (see effective_scale_notes in open_project).
    tl.project_scale_notes.clear();

    prepare_source_paths_for_save(tl, project_path)
}
