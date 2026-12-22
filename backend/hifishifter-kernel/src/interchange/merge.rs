//! The tail every import shares: merge the imported tracks, clips and per-root-track params
//! into the current timeline.
//!
//! Before this module, the four app commands (REAPER project import, VocalShifter project
//! import, REAPER clipboard paste, VocalShifter clipboard paste) each carried their own copy
//! of "append tracks -> push clips -> merge params -> extend the project length -> find the
//! pitch-source roots". Only the params step differs between them, so it is a `ParamsMerge`
//! mode here. Locking, undo checkpoints, engine updates and pitch-analysis scheduling stay
//! with the caller.

use std::collections::{BTreeMap, HashSet};

use crate::state::{Clip, SynthPipelineKind, TimelineState, Track, TrackParamsState};

/// How imported per-root-track params join the existing ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamsMerge {
    /// Project import: an imported entry replaces any existing entry for the same track id.
    Replace,
    /// REAPER clipboard paste. Entries are keyed by the root of their (possibly child) target
    /// track. An existing entry takes only the imported pending pitch offset and the imported
    /// curves' non-default spans (see `merge_extra_curve_span`).
    ReaperPaste,
    /// VocalShifter clipboard paste. An existing entry keeps the user's pitch frames and takes
    /// imported pitch only where it has none; curves overwrite per frame where the import
    /// differs from the track's pad value; scalar extra params overwrite.
    VocalShifterPaste,
}

/// Merges an import into `tl`, in the order all import commands used:
/// 1. `append_imported_tracks` (after the existing tracks, sibling order rewritten);
/// 2. push the clips;
/// 3. merge `params_by_root_track` per `mode`;
/// 4. set `compose_enabled` on `compose_tracks`;
/// 5. extend `project_sec` to the end of the last clip.
pub fn merge_import(
    tl: &mut TimelineState,
    tracks: Vec<Track>,
    clips: Vec<Clip>,
    params_by_root_track: BTreeMap<String, TrackParamsState>,
    mode: ParamsMerge,
    compose_tracks: &[String],
) {
    tl.append_imported_tracks(tracks);
    tl.clips.extend(clips);

    match mode {
        ParamsMerge::Replace => {
            for (track_id, params) in params_by_root_track {
                tl.params_by_root_track.insert(track_id, params);
            }
        }
        ParamsMerge::ReaperPaste => merge_reaper_paste_params(tl, params_by_root_track),
        ParamsMerge::VocalShifterPaste => merge_vocalshifter_paste_params(tl, params_by_root_track),
    }

    for track in &mut tl.tracks {
        if compose_tracks.contains(&track.id) && !track.compose_enabled {
            track.compose_enabled = true;
        }
    }

    let max_end = tl
        .clips
        .iter()
        .map(|c| c.start_sec + c.length_sec)
        .fold(tl.project_sec, f64::max);
    tl.project_sec = max_end;
}

/// Root tracks that hold a MIDI pitch-reference clip: the caller schedules pitch analysis for
/// each. Order is unspecified (it came from a `HashSet` in every former copy).
pub fn pitch_source_roots(tl: &TimelineState) -> Vec<String> {
    tl.clips
        .iter()
        .filter(|c| c.has_pitch_source())
        .filter_map(|c| tl.resolve_root_track_id(&c.track_id))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect()
}

/// Root tracks of a REAPER paste whose pending pitch offset is non-zero somewhere: these get
/// `compose_enabled`.
pub fn tracks_with_pitch_offset(
    params_by_root_track: &BTreeMap<String, TrackParamsState>,
) -> Vec<String> {
    params_by_root_track
        .iter()
        .filter(|(_, p)| {
            p.pending_pitch_offset
                .as_ref()
                .map(|offsets| offsets.iter().any(|&v| v.abs() > 1e-6))
                .unwrap_or(false)
        })
        .map(|(tid, _)| tid.clone())
        .collect()
}

fn merge_reaper_paste_params(
    tl: &mut TimelineState,
    params_by_root_track: BTreeMap<String, TrackParamsState>,
) {
    for (track_id, new_params) in params_by_root_track {
        // The paste target may be a child track: curves and pending offsets go to its root.
        let root_id = tl
            .resolve_root_track_id(&track_id)
            .unwrap_or_else(|| track_id.clone());
        if let Some(existing) = tl.params_by_root_track.get_mut(&root_id) {
            // Track already has pitch data: only set the pending offset.
            if let Some(ref offsets) = new_params.pending_pitch_offset {
                existing.pending_pitch_offset = Some(offsets.clone());
            }
            // Envelope promotion / ENVSEG segment curves: overwrite the imported non-default
            // span (existing user automation outside it is untouched).
            for (key, imported) in &new_params.extra_curves {
                merge_extra_curve_span(existing, key, imported);
            }
        } else {
            tl.params_by_root_track.insert(root_id, new_params);
        }
    }
}

/// Merges an imported curve into the existing root entry by overwriting its "non-default span".
///
/// - `imported` is a timeline-global frame array (same frame base as the root entry, 5 ms);
/// - span = first..last frame that deviates from the default; overwrite inside the span and
///   leave existing data outside it untouched;
/// - where the curve is too short, fill with the parameter default (volume=1.0, pan=0.0).
pub fn merge_extra_curve_span(existing: &mut TrackParamsState, key: &str, imported: &[f32]) {
    let default_value: f32 = match key {
        "volume" | "hifigan_volume" => 1.0,
        "pan" => 0.0,
        _ => 0.0,
    };
    let Some(first) = imported
        .iter()
        .position(|v| (v - default_value).abs() > 1e-6)
    else {
        return;
    };
    let last = imported
        .iter()
        .rposition(|v| (v - default_value).abs() > 1e-6)
        .unwrap_or(first);
    let required_len = last + 1;
    let curve = existing
        .extra_curves
        .entry(key.to_string())
        .or_insert_with(|| vec![default_value; required_len]);
    if curve.len() < required_len {
        curve.resize(required_len, default_value);
    }
    curve[first..=last].copy_from_slice(&imported[first..=last]);
}

fn merge_vocalshifter_paste_params(
    tl: &mut TimelineState,
    params_by_root_track: BTreeMap<String, TrackParamsState>,
) {
    for (track_id, new_params) in params_by_root_track {
        // This root track's algorithm (decides how parameter defaults resolve).
        let merge_kind = tl
            .tracks
            .iter()
            .find(|t| t.id == track_id)
            .map(|t| SynthPipelineKind::from_track_algo(&t.pitch_analysis_algo))
            .unwrap_or(SynthPipelineKind::NsfHifiganOnnx);
        let Some(existing) = tl.params_by_root_track.get_mut(&track_id) else {
            tl.params_by_root_track.insert(track_id, new_params);
            continue;
        };
        // Track already has user pitch: keep user frames, accept new data only on frames with
        // no edit yet; overwriting per frame would replace the user's tuned pitch.
        if new_params.pitch_edit_user_modified {
            let len = existing.pitch_edit.len().max(new_params.pitch_edit.len());
            if existing.pitch_edit.len() < len {
                existing.pitch_edit.resize(len, 0.0);
                existing.pitch_orig.resize(len, 0.0);
            }
            for (i, &v) in new_params.pitch_edit.iter().enumerate() {
                if v <= 0.0 || i >= existing.pitch_edit.len() {
                    continue;
                }
                let existing_value = existing.pitch_edit[i];
                if !(existing_value.is_finite() && existing_value.abs() > 1e-6) {
                    existing.pitch_edit[i] = v;
                }
            }
            existing.pitch_edit_user_modified = true;
        }
        // Merge extra_curves: overwrite non-default values per frame (like the pitch merge).
        for (key, new_curve) in &new_params.extra_curves {
            // Reference = the "no data on this frame" value: for dyn the keep-original
            // sentinel, not the descriptor default 1.0 (that would flatten the level).
            let default_val =
                crate::renderer::common_params::automation_curve_pad_value(merge_kind, key);
            let existing_curve = existing
                .extra_curves
                .entry(key.clone())
                .or_insert_with(|| vec![default_val; new_curve.len()]);
            if existing_curve.len() < new_curve.len() {
                existing_curve.resize(new_curve.len(), default_val);
            }
            for (i, &v) in new_curve.iter().enumerate() {
                if (v - default_val).abs() > 1e-6 && i < existing_curve.len() {
                    existing_curve[i] = v;
                }
            }
        }
        // Merge extra_params (overwrite existing values).
        for (key, &val) in &new_params.extra_params {
            existing.extra_params.insert(key.clone(), val);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params_with_curve(key: &str, curve: Vec<f32>) -> TrackParamsState {
        let mut p = TrackParamsState::default();
        p.extra_curves.insert(key.to_string(), curve);
        p
    }

    #[test]
    fn replace_inserts_tracks_clips_params_and_extends_the_project() {
        let mut tl = TimelineState::default();
        let before_tracks = tl.tracks.len();
        let mut imported = TimelineState::default();
        imported.tracks[0].id = "imported_track".to_string();
        let track_id = imported.tracks[0].id.clone();
        let clip_id = imported.add_clip(
            Some(track_id.clone()),
            Some("c".into()),
            Some(500.0),
            Some(1.0),
            None,
            Default::default(),
        );
        imported
            .params_by_root_track
            .insert(track_id.clone(), TrackParamsState::default());
        let project_before = tl.project_sec;

        merge_import(
            &mut tl,
            imported.tracks,
            imported.clips,
            imported.params_by_root_track,
            ParamsMerge::Replace,
            &[],
        );

        assert_eq!(tl.tracks.len(), before_tracks + 1);
        assert!(tl.clips.iter().any(|c| c.id == clip_id));
        assert!(tl.params_by_root_track.contains_key(&track_id));
        assert!(tl.project_sec >= 501.0 - 1e-9 && tl.project_sec >= project_before);
    }

    #[test]
    fn reaper_paste_overwrites_only_the_non_default_span() {
        let mut tl = TimelineState::default();
        let root = tl.tracks[0].id.clone();
        tl.params_by_root_track
            .insert(root.clone(), params_with_curve("pan", vec![0.5; 6]));
        let mut imported = BTreeMap::new();
        imported.insert(
            root.clone(),
            params_with_curve("pan", vec![0.0, 0.0, -1.0, -0.5, 0.0]),
        );

        merge_import(
            &mut tl,
            vec![],
            vec![],
            imported,
            ParamsMerge::ReaperPaste,
            &[],
        );

        let pan = &tl.params_by_root_track[&root].extra_curves["pan"];
        assert_eq!(pan, &vec![0.5, 0.5, -1.0, -0.5, 0.5, 0.5]);
    }

    #[test]
    fn vocalshifter_paste_keeps_existing_user_pitch() {
        let mut tl = TimelineState::default();
        let root = tl.tracks[0].id.clone();
        let mut existing = TrackParamsState::default();
        existing.pitch_edit = vec![60.0, 0.0, 0.0];
        existing.pitch_orig = vec![0.0; 3];
        tl.params_by_root_track.insert(root.clone(), existing);
        let mut new_params = TrackParamsState::default();
        new_params.pitch_edit = vec![70.0, 71.0, 0.0, 72.0];
        new_params.pitch_edit_user_modified = true;
        let mut imported = BTreeMap::new();
        imported.insert(root.clone(), new_params);

        merge_import(
            &mut tl,
            vec![],
            vec![],
            imported,
            ParamsMerge::VocalShifterPaste,
            &[],
        );

        let merged = &tl.params_by_root_track[&root];
        assert_eq!(merged.pitch_edit, vec![60.0, 71.0, 0.0, 72.0]);
        assert_eq!(merged.pitch_orig.len(), 4);
        assert!(merged.pitch_edit_user_modified);
    }

    #[test]
    fn compose_tracks_are_enabled_and_offsets_are_detected() {
        let mut tl = TimelineState::default();
        let root = tl.tracks[0].id.clone();
        tl.tracks[0].compose_enabled = false;
        let mut p = TrackParamsState::default();
        p.pending_pitch_offset = Some(vec![0.0, 0.25]);
        let mut map = BTreeMap::new();
        map.insert(root.clone(), p);
        map.insert("silent".to_string(), TrackParamsState::default());
        let compose = tracks_with_pitch_offset(&map);
        assert_eq!(compose, vec![root.clone()]);

        merge_import(
            &mut tl,
            vec![],
            vec![],
            BTreeMap::new(),
            ParamsMerge::Replace,
            &compose,
        );
        assert!(tl.tracks[0].compose_enabled);
    }
}
