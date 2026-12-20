//! Clip moves: ripple shift, gap closing, removal and `move_clips`.
//!
//! Design notes: docs/backend/hifishifter-kernel/state/clips.md

use crate::state::model::*;
use std::collections::HashSet;

impl TimelineState {
    /// Ripple edit: shifts clips after the edit point (`origin`) that are not in the edited
    /// set by `delta_sec` (seconds, signed).
    ///
    /// - `edited_ids`: clips the edit acted on directly; excluded from the shift.
    /// - `affected_tracks`: `Some(set)` shifts only those tracks (Track mode); `None` means
    ///   all tracks (All mode). Off mode is skipped by the caller.
    /// - `move_linked_params`: also shift the linked param curves (same as a drag move).
    ///
    /// Returns the ids of the shifted clips (for scheduling pitch reanalysis).
    pub fn ripple_shift_clips(
        &mut self,
        edited_ids: &[&str],
        affected_tracks: Option<&HashSet<String>>,
        origin: f64,
        delta_sec: f64,
        move_linked_params: bool,
    ) -> Vec<String> {
        if !delta_sec.is_finite() || delta_sec.abs() < 1e-9 {
            return Vec::new();
        }
        let edited: HashSet<&str> = edited_ids.iter().copied().collect();
        let origin_ok = origin.is_finite();

        // Collect clip ids and targets (all affected clips share one delta).
        let mut moves: Vec<MoveClipPayload> = Vec::new();
        let mut shifted_ids: Vec<String> = Vec::new();
        for clip in &self.clips {
            if edited.contains(clip.id.as_str()) {
                continue;
            }
            if let Some(tracks) = affected_tracks {
                if !tracks.contains(&clip.track_id) {
                    continue;
                }
            }
            if !origin_ok || clip.start_sec + 1e-9 < origin {
                continue;
            }
            let next_start = (clip.start_sec + delta_sec).max(0.0);
            moves.push(MoveClipPayload {
                clip_id: clip.id.clone(),
                start_sec: next_start,
                track_id: None,
                ..Default::default()
            });
            shifted_ids.push(clip.id.clone());
        }
        if moves.is_empty() {
            return Vec::new();
        }
        self.move_clips(&moves, move_linked_params);
        shifted_ids
    }

    /// Close Gaps: computes the left shifts that remove gaps between all clips on `track_id`
    /// after `from_sec` (pure; no state change).
    ///
    /// - Clips before `from_sec` stay and only advance the cursor; the clip containing
    ///   `from_sec` is an anchor and stays.
    /// - The first affected clip aligns to the end of the last clip before it (0 if none).
    /// - A clip with a positive gap shifts left to the cursor (max end of placed content).
    /// - A clip that overlapped / touched its predecessor inherits the predecessor's shift,
    ///   keeping crossfade overlaps; the cursor is `max(cursor, clip_end)`.
    ///
    /// The returned `MoveClipPayload` list feeds [`TimelineState::move_clips`] directly (linked
    /// params and undo checkpoint are the caller's decision).
    pub fn close_track_gaps_moves(&self, track_id: &str, from_sec: f64) -> Vec<MoveClipPayload> {
        let rows = self
            .clips
            .iter()
            .filter(|clip| clip.track_id == track_id)
            .map(|clip| (clip.id.clone(), clip.start_sec, clip.length_sec))
            .collect::<Vec<_>>();
        close_track_gaps_moves_from(&rows, from_sec)
    }

    /// Deletes several clips with a single state change.
    pub fn remove_clips(&mut self, clip_ids: &[String]) {
        let id_set: HashSet<&str> = clip_ids.iter().map(|s| s.as_str()).collect();
        self.clips.retain(|c| !id_set.contains(c.id.as_str()));
        if let Some(ref sel) = self.selected_clip_id {
            if id_set.contains(sel.as_str()) {
                self.selected_clip_id = None;
            }
        }
        // Deleting a MIDI clip leaves "taken from" provenance dangling: fall back to the
        // take's own notes right away.
        self.project_pitch_references();
    }

    pub fn move_clips(&mut self, moves: &[MoveClipPayload], move_linked_params: bool) {
        #[derive(Debug)]
        struct LinkedMovePlan {
            old_root_track_id: String,
            old_start_sec: f64,
            clip_length_sec: f64,
            source_extra_keys: Vec<String>,
            new_root_track_id: String,
            new_start_sec: f64,
            linked_params: LinkedParamCurvesPayload,
        }

        #[derive(Debug)]
        struct MovePlan {
            clip_id: String,
            new_track_id: String,
            new_start_sec: f64,
            new_end_sec: f64,
            linked_move: Option<LinkedMovePlan>,
        }

        let mut seen_clip_ids = HashSet::new();
        let mut plans = Vec::new();

        for requested_move in moves {
            if !seen_clip_ids.insert(requested_move.clip_id.clone()) {
                continue;
            }

            let Some((old_track_id, old_start_sec, clip_length_sec)) = self
                .clips
                .iter()
                .find(|clip| clip.id == requested_move.clip_id)
                .map(|clip| {
                    (
                        clip.track_id.clone(),
                        clip.start_sec,
                        clip.length_sec.max(0.0),
                    )
                })
            else {
                continue;
            };

            let new_start_sec = requested_move.start_sec.max(0.0);
            let new_track_id = requested_move
                .track_id
                .clone()
                .filter(|track_id| self.tracks.iter().any(|track| track.id == *track_id))
                .unwrap_or_else(|| old_track_id.clone());

            let linked_move = if move_linked_params && clip_length_sec > 0.0 {
                let old_root_track_id = self.resolve_root_track_id(&old_track_id);
                let new_root_track_id = self.resolve_root_track_id(&new_track_id);
                match (old_root_track_id, new_root_track_id) {
                    (Some(old_root_track_id), Some(new_root_track_id))
                        if old_root_track_id != new_root_track_id
                            || (new_start_sec - old_start_sec).abs() > f64::EPSILON =>
                    {
                        let source_extra_keys = self
                            .params_by_root_track
                            .get(&old_root_track_id)
                            .map(|entry| entry.extra_curves.keys().cloned().collect::<Vec<_>>())
                            .unwrap_or_default();
                        self.extract_linked_params_from_root_range(
                            &old_root_track_id,
                            old_start_sec,
                            clip_length_sec,
                        )
                        .map(|linked_params| LinkedMovePlan {
                            old_root_track_id,
                            old_start_sec,
                            clip_length_sec,
                            source_extra_keys,
                            new_root_track_id,
                            new_start_sec,
                            linked_params,
                        })
                    }
                    _ => None,
                }
            } else {
                None
            };

            plans.push(MovePlan {
                clip_id: requested_move.clip_id.clone(),
                new_track_id,
                new_start_sec,
                new_end_sec: new_start_sec + clip_length_sec,
                linked_move,
            });
        }

        for plan in &plans {
            if let Some(clip) = self.clips.iter_mut().find(|clip| clip.id == plan.clip_id) {
                clip.start_sec = plan.new_start_sec;
                clip.track_id = plan.new_track_id.clone();
            }
            self.ensure_project_end_sec(plan.new_end_sec);
        }

        let linked_moves: Vec<&LinkedMovePlan> = plans
            .iter()
            .filter_map(|plan| plan.linked_move.as_ref())
            .collect();
        for linked_move in &linked_moves {
            self.clear_linked_params_in_root_range(
                &linked_move.old_root_track_id,
                linked_move.old_start_sec,
                linked_move.clip_length_sec,
                !linked_move.linked_params.pitch_edit.is_empty(),
                Some(&linked_move.source_extra_keys),
            );
        }
        for linked_move in linked_moves {
            self.apply_linked_params_to_root_range(
                &linked_move.new_root_track_id,
                linked_move.new_start_sec,
                &linked_move.linked_params,
            );
        }
    }
}
