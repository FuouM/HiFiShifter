//! Silence removal (`apply_silence_removal`).
//!
//! Design notes: docs/backend/hifishifter-kernel/state/clips.md

use crate::state::model::*;

impl TimelineState {
    /// Silence cut: splits each clip at silence boundaries (reusing [`Self::split_clip`]),
    /// then deletes silent parts / closes gaps / sets cut-edge fades per the action.
    ///
    /// `per_clip`: `(clip_id, silence ranges)`, in **absolute timeline seconds**, ascending and
    /// merged (from the analysis layer). With `move_linked_params`, closing moves go through
    /// [`Self::move_clips`] and silent-range curves reset to reference values.
    pub fn apply_silence_removal(
        &mut self,
        per_clip: &[(String, Vec<(f64, f64)>)],
        action: SilenceRemovalAction,
        delete_silent_clips: bool,
        cut_fade_sec: f64,
        move_linked_params: bool,
    ) -> SilenceRemovalOutcome {
        let mut outcome = SilenceRemovalOutcome::default();
        let eps = 1e-4;
        for (clip_id, regions) in per_clip {
            let Some(clip) = self.clips.iter().find(|c| c.id == *clip_id) else {
                continue;
            };
            let track_id = clip.track_id.clone();
            let clip_start = clip.start_sec;
            let clip_end = clip.start_sec + clip.length_sec;
            // Defensive clamp into the clip range (the analysis layer already guarantees it).
            let regions: Vec<(f64, f64)> = regions
                .iter()
                .map(|(s, e)| ((*s).max(clip_start), (*e).min(clip_end)))
                .filter(|(s, e)| *e - *s > eps)
                .collect();
            if regions.is_empty() {
                outcome.kept_clip_ids.push(clip_id.clone());
                continue;
            }

            let fully_silent = regions.first().unwrap().0 <= clip_start + eps
                && regions.last().unwrap().1 >= clip_end - eps
                && regions.windows(2).all(|w| w[1].0 - w[0].1 <= eps);
            if fully_silent {
                if delete_silent_clips {
                    outcome.removed_clip_ids.push(clip_id.clone());
                    self.remove_clips(std::slice::from_ref(clip_id));
                } else {
                    outcome.kept_clip_ids.push(clip_id.clone());
                }
                continue;
            }

            let mut cuts: Vec<f64> = regions
                .iter()
                .flat_map(|(s, e)| [*s, *e])
                .filter(|t| *t > clip_start + eps && *t < clip_end - eps)
                .collect();
            cuts.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            cuts.dedup_by(|a, b| (*a - *b).abs() < 1e-6);

            // Split: the left part keeps the id; with ascending cuts the cut segment is
            // always the rightmost one.
            let mut pieces: Vec<String> = Vec::new();
            let mut right_id = clip_id.clone();
            for cut in &cuts {
                match self.split_clip(&right_id, *cut) {
                    Some(new_id) => {
                        pieces.push(right_id.clone());
                        right_id = new_id;
                    }
                    None => break,
                }
            }
            pieces.push(right_id);

            let pieces_info: Vec<(String, f64, f64)> = pieces
                .iter()
                .filter_map(|id| {
                    self.clips
                        .iter()
                        .find(|c| c.id == *id)
                        .map(|c| (c.id.clone(), c.start_sec, c.start_sec + c.length_sec))
                })
                .collect();
            let is_silent_piece = |s: f64, e: f64| {
                regions
                    .iter()
                    .any(|(rs, re)| s >= rs - eps && e <= re + eps)
            };
            let silent_ids: Vec<String> = pieces_info
                .iter()
                .filter(|(_, s, e)| is_silent_piece(*s, *e))
                .map(|(id, _, _)| id.clone())
                .collect();
            let audible: Vec<(String, f64, f64)> = pieces_info
                .iter()
                .filter(|(_, s, e)| !is_silent_piece(*s, *e))
                .map(|(id, s, e)| (id.clone(), *s, *e))
                .collect();

            if let Some(root) = self.resolve_root_track_id(&track_id) {
                outcome.touched_root_track_ids.insert(root);
            }

            if action == SilenceRemovalAction::Split {
                // Split only: silent parts stay as separate clips, no fades (left to the user).
                for (id, _, _) in &pieces_info {
                    outcome.kept_clip_ids.push(id.clone());
                }
                continue;
            }

            if audible.is_empty() {
                // Fallback: no audible segment after splitting (fully_silent should catch it).
                if delete_silent_clips {
                    self.remove_clips(&silent_ids);
                    outcome.removed_clip_ids.extend(silent_ids);
                } else {
                    for (id, _, _) in &pieces_info {
                        outcome.kept_clip_ids.push(id.clone());
                    }
                }
                continue;
            }

            // Close: first clear root-track curves in silent ranges (before the move, while old
            // window data is intact; extract/apply only covers the clip's own window).
            if action == SilenceRemovalAction::Close && move_linked_params {
                if let Some(root) = self.resolve_root_track_id(&track_id) {
                    let had_user_pitch = self
                        .params_by_root_track
                        .get(&root)
                        .map(|e| e.pitch_edit_user_modified)
                        .unwrap_or(false);
                    for (rs, re) in &regions {
                        self.clear_linked_params_in_root_range(
                            &root,
                            *rs,
                            re - rs,
                            had_user_pitch,
                            None,
                        );
                    }
                }
            }

            if !silent_ids.is_empty() {
                outcome.removed_clip_ids.extend(silent_ids.iter().cloned());
                self.remove_clips(&silent_ids);
            }

            // Close: close within the clip by packing audible segments from the clip start.
            if action == SilenceRemovalAction::Close {
                let mut moves: Vec<MoveClipPayload> = Vec::new();
                let mut cursor = clip_start;
                for (id, s, e) in &audible {
                    let len = e - s;
                    if *s > cursor + 1e-9 {
                        moves.push(MoveClipPayload {
                            clip_id: id.clone(),
                            start_sec: cursor,
                            track_id: None,
                            ..Default::default()
                        });
                        cursor += len;
                    } else {
                        // Touching / overlapping: stay; cursor takes the max end.
                        cursor = cursor.max(*e);
                    }
                }
                if !moves.is_empty() {
                    self.move_clips(&moves, move_linked_params);
                }
            }

            // Cut-edge fades (the cut edge is judged by the original pre-cut positions).
            if cut_fade_sec > 1e-6 {
                for (id, s, _) in &audible {
                    if *s > clip_start + 1e-6 {
                        if let Some(c) = self.clips.iter_mut().find(|c| c.id == *id) {
                            c.fade_in_sec = cut_fade_sec.min(c.length_sec * 0.5);
                        }
                    }
                }
                for (id, _, e) in &audible {
                    if *e < clip_end - 1e-6 {
                        if let Some(c) = self.clips.iter_mut().find(|c| c.id == *id) {
                            c.fade_out_sec = cut_fade_sec.min(c.length_sec * 0.5);
                        }
                    }
                }
            }

            for (id, _, _) in &audible {
                outcome.kept_clip_ids.push(id.clone());
            }
        }
        outcome
    }
}
