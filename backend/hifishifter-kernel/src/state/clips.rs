//! `TimelineState` clip command layer: add, move, delete, state patching, bulk create/copy,
//! split (with transitions), glue, grouping, silence cut, import/replace, pitch-reference
//! conversion.
//!
//! Design notes: docs/backend/hifishifter-kernel/state/clips.md

use super::model::*;
use crate::audio_utils::try_read_wav_info;
use crate::midi_import::MidiNoteEvent;
use crate::models::PitchRange;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use uuid::Uuid;

impl TimelineState {
    /// Adds a clip (blank / referencing existing media). Does **not** decide the import
    /// channel policy (it runs under the lock; smart mode decodes audio): callers compute it
    /// outside the lock with `crate::channel_policy::precompute_decision`, then call
    /// [`Self::apply_channel_decision_to_clip`] inside.
    pub fn add_clip(
        &mut self,
        track_id: Option<String>,
        name: Option<String>,
        start_sec: Option<f64>,
        length_sec: Option<f64>,
        source_path: Option<String>,
    ) -> String {
        let track_id = track_id
            .or_else(|| self.selected_track_id.clone())
            .or_else(|| self.tracks.first().map(|t| t.id.clone()))
            .unwrap_or_else(|| self.add_track(Some("Main".to_string()), None, None));

        if !self.tracks.iter().any(|t| t.id == track_id) {
            // Create missing track.
            self.tracks.push(Track {
                id: track_id.clone(),
                name: "Track".to_string(),
                parent_id: None,
                order: self.next_track_order,
                muted: false,
                solo: false,
                volume: 1.0,

                compose_enabled: false,
                pitch_analysis_algo: PitchAnalysisAlgo::default(),
                color: track_palette_color(self.tracks.len()),
            });
            // Keep "Vec order == display order" (the new track goes last).
            self.normalize_track_vec();
        }

        // If this is a new clip referencing an existing audio source, inherit cached metadata
        // (duration + waveform preview) from any existing clip that already has it.
        let inherited = source_path.as_deref().and_then(|sp| {
            self.clips
                .iter()
                .find(|c| c.source_path.as_deref() == Some(sp) && c.waveform_preview.is_some())
                .map(|c| {
                    (
                        c.duration_sec,
                        c.duration_frames,
                        c.source_sample_rate,
                        c.waveform_preview.clone(),
                        c.pitch_range.clone(),
                        c.source_channels,
                    )
                })
        });

        let id = new_id("clip");
        let ss = start_sec.unwrap_or(self.playhead_sec).max(0.0);
        let ls = length_sec.unwrap_or(4.0).max(0.01);
        self.ensure_project_end_sec(ss + ls);

        // If no inherited metadata (duration / waveform) is available for this
        // source_path, try to read basic audio info and a preview from the file
        // so newly created clips (e.g. pasted ones) display waveforms.
        let mut computed_duration_sec = inherited.as_ref().and_then(|v| v.0);
        let mut computed_duration_frames = inherited.as_ref().and_then(|v| v.1);
        let mut computed_source_sr = inherited.as_ref().and_then(|v| v.2);
        let mut computed_waveform = inherited.as_ref().and_then(|v| v.3.clone());
        let mut computed_source_channels: Option<u16> = inherited.as_ref().and_then(|v| v.5);
        let mut computed_mtime: Option<u64> = None;
        let mut computed_size: Option<u64> = None;
        let mut computed_fp: Option<u64> = None;

        if computed_waveform.is_none() {
            if let Some(sp) = source_path.as_deref() {
                let p = std::path::Path::new(sp);
                if p.exists() {
                    // Record file metadata + content fingerprint to detect external edits.
                    if let Ok(meta) = std::fs::metadata(p) {
                        computed_size = Some(meta.len());
                        computed_mtime = meta
                            .modified()
                            .ok()
                            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                            .map(|d| d.as_secs());
                    }
                    computed_fp = crate::audio_utils::compute_file_fingerprint(p);
                    // Video files get only an O(1) header probe (a full decode for the preview
                    // would block big imports and be overwritten later); the frontend requests
                    // waveform peaks on demand.
                    let info = if crate::media::is_video_extension(p) {
                        crate::audio_utils::try_read_audio_header_only(p)
                    } else {
                        crate::audio_utils::try_read_wav_info(p, 4096)
                    };
                    if let Some(info) = info {
                        computed_duration_sec = Some(info.duration_sec);
                        computed_duration_frames = Some(info.total_frames);
                        computed_source_sr = Some(info.sample_rate);
                        computed_waveform = Some(info.waveform_preview);
                        computed_source_channels = if info.channels > 0 {
                            Some(info.channels)
                        } else {
                            None
                        };
                    }
                }
            }
        }

        let clip = Clip {
            loop_period_sec: None,
            takes: vec![],
            active_take_id: None,
            id: id.clone(),
            group_id: None,
            track_id: track_id.clone(),
            name: name.unwrap_or_else(|| "Clip".to_string()),
            start_sec: ss,
            length_sec: ls,
            color: default_clip_color(),
            source_path,
            source_path_relative: None,
            duration_sec: computed_duration_sec,
            duration_frames: computed_duration_frames,
            source_sample_rate: computed_source_sr,
            source_file_mtime: computed_mtime,
            source_file_size: computed_size,
            source_file_fingerprint: computed_fp,
            content_id: None,
            content_identity: None,
            waveform_preview: computed_waveform,
            pitch_range: inherited
                .as_ref()
                .and_then(|v| v.4.clone())
                .or(Some(PitchRange {
                    min: -24.0,
                    max: 24.0,
                })),
            gain: 1.0,
            clip_gain: 1.0,
            muted: false,
            source_start_sec: 0.0,
            source_end_sec: computed_duration_sec.unwrap_or(ls),
            playback_rate: 1.0,
            clip_playback_rate: 1.0,
            reversed: false,
            channel_mode: 0,
            source_channels: computed_source_channels,
            // New clips follow the "loop new audio blocks" setting on every creation path.
            loop_enabled: crate::config::loop_new_clips_default(),
            snap_offset_sec: 0.0,
            fade_in_sec: 0.0,
            fade_out_sec: 0.0,
            fade_in_shape: 1.0,
            fade_out_shape: 1.0,
            fade_in_dir: 0.0,
            fade_out_dir: 0.0,
            fade_in_s: 0.0,
            fade_out_s: 0.0,
            fade_in_curve: String::new(),
            fade_out_curve: String::new(),
            auto_fade_in_sec: 0.0,
            auto_fade_out_sec: 0.0,
            extra_curves: None,
            extra_params: None,
            formant_morph: None,
            midi_note_data: None,
            midi_fill_gaps: false,
            midi_take: None,
        };
        self.clips.push(clip);
        // Always populate file metadata (also when the waveform was inherited without metadata).
        if let Some(last) = self.clips.last_mut() {
            last.sync_take_from_flat();
            Self::populate_clip_file_metadata(last);
        }
        self.selected_clip_id = Some(id.clone());
        self.playhead_sec = ss;
        id
    }

    /// Applies an import channel decision, precomputed **outside the lock**, to the clip's
    /// active take. No decode, no IO; returns whether anything changed. The decision comes
    /// from `crate::channel_policy::precompute_decision`, which decodes: never call it
    /// while holding the lock.
    pub fn apply_channel_decision_to_clip(
        &mut self,
        clip_id: &str,
        resolution: crate::channel_policy::ChannelResolution,
    ) -> bool {
        let Some(clip) = self.clips.iter_mut().find(|c| c.id == clip_id) else {
            return false;
        };
        if clip.takes.is_empty() {
            clip.sync_take_from_flat();
        }
        let Some(take) = clip.takes.first_mut() else {
            return false;
        };
        if !crate::channel_policy::apply_resolution(take, resolution).mode_changed {
            return false;
        }
        // Channel mode is part of the active take's projection; sync it after writing the
        // take or the next normalize/sync overwrites it with the old value.
        let take = take.clone();
        take.apply_to_clip(clip);
        true
    }

    /// Load boundary: clears **untrusted forged user seals** back to "undecided" and returns
    /// the number of cleared records. A `ORIGIN_USER` record without `chosen_mode` is forged
    /// (see docs); real user choices carry `chosen_mode` and are untouched.
    pub fn clear_untrusted_channel_seals(&mut self) -> usize {
        let mut cleared = 0usize;
        for clip in &mut self.clips {
            for take in &mut clip.takes {
                if take.channel_decision.is_some_and(
                    crate::channel_decision::ChannelDecisionRecord::is_untrusted_user_seal,
                ) {
                    take.channel_decision = None;
                    cleared += 1;
                }
            }
        }
        cleared
    }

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

    pub fn set_clip_state(
        &mut self,
        clip_id: &str,
        length_sec: Option<f64>,
        take_gain: Option<f32>,
        muted: Option<bool>,
        source_start_sec: Option<f64>,
        source_end_sec: Option<f64>,
        playback_rate: Option<f32>,
        reversed: Option<bool>,
        fade_in_sec: Option<f64>,
        fade_out_sec: Option<f64>,
    ) {
        self.patch_clip_state(
            clip_id,
            ClipStatePatch {
                name: None,
                start_sec: None,
                length_sec,
                take_gain,
                muted,
                source_start_sec,
                source_end_sec,
                playback_rate,
                clip_playback_rate: None,
                reversed,
                loop_enabled: None,
                snap_offset_sec: None,
                fade_in_sec,
                fade_out_sec,
                fade_in_shape: None,
                fade_out_shape: None,
                fade_in_dir: None,
                fade_out_dir: None,
                fade_in_s: None,
                fade_out_s: None,
                auto_fade_in_sec: None,
                auto_fade_out_sec: None,
                color: None,
                formant_morph: None,
                channel_mode: None,
                host_group_id: None,
                item_gain: None,
            },
        );
    }

    pub fn patch_clip_state(&mut self, clip_id: &str, patch: ClipStatePatch) {
        let content_sync_patch = patch.clone();
        let mut end_sec: Option<f64> = None;
        if let Some(c) = self.clips.iter_mut().find(|c| c.id == clip_id) {
            /*
             * "Sync edit all takes" source windows are **relative**: the pre-edit flat
             * projection and active take rate are needed to turn the patch's absolute write
             * into shifts of the other takes.
             */
            let before_source_start_sec = c.source_start_sec;
            let before_source_end_sec = c.source_end_sec;
            let before_active_take_rate = c
                .takes
                .get(c.active_take_index().min(c.takes.len().saturating_sub(1)))
                .map(|take| take.playback_rate)
                .filter(|rate| rate.is_finite() && *rate > 1e-6)
                .unwrap_or(1.0);
            if let Some(v) = patch.name {
                c.name = v;
            }
            if let Some(v) = patch.start_sec {
                c.start_sec = v.max(0.0);
            }
            if let Some(v) = patch.length_sec {
                c.length_sec = v.max(0.0);
            }
            if let Some(v) = patch.take_gain {
                // Take level: write the projection and sync into the active take (authoritative).
                c.gain = crate::gain::clamp_take_gain(v);
            }
            if let Some(v) = patch.item_gain {
                c.clip_gain = crate::gain::clamp_gain(v);
            }
            if let Some(v) = patch.muted {
                c.muted = v;
            }
            if let Some(v) = patch.source_start_sec {
                if v.is_finite() {
                    // Negative values are allowed (slip past the source start = leading silence).
                    // Keep a reasonable bound to avoid accidental extreme values.
                    c.source_start_sec = v.clamp(-1_000_000.0, 1_000_000.0);
                }
            }
            if let Some(v) = patch.source_end_sec {
                // Frontend contract: source_end < 0 is legal (a reversed clip's window anchors
                // at se; the whole window may lie below the media as silence). Clamping to 0
                // would make drags look fine and then jump after a backend snapshot.
                if v.is_finite() {
                    c.source_end_sec = v.clamp(-1_000_000.0, 1_000_000.0);
                }
            }
            if let Some(v) = patch.playback_rate {
                c.playback_rate = v.clamp(0.1, 10.0);
            }
            if let Some(v) = patch.clip_playback_rate {
                let next_clip_rate = v.clamp(0.1, 10.0);
                // A clip-level rate change only changes the multiplier: recompute the effective
                // rate from the active take's own rate (take rate untouched). With empty takes
                // (legacy flat data) the take rate is "effective rate / old multiplier".
                let old_clip_rate =
                    if c.clip_playback_rate.is_finite() && c.clip_playback_rate > 1e-6 {
                        c.clip_playback_rate
                    } else {
                        1.0
                    };
                let take_rate = if c.takes.is_empty() {
                    c.playback_rate / old_clip_rate
                } else {
                    c.active_take().playback_rate
                };
                let take_rate = if take_rate.is_finite() && take_rate > 1e-6 {
                    take_rate
                } else {
                    1.0
                };
                c.clip_playback_rate = next_clip_rate;
                c.playback_rate = next_clip_rate * take_rate;
                // If the request also carries a target effective rate, it wins; take rates are
                // derived from the new multiplier below so active / inactive takes agree.
                if let Some(v) = patch.playback_rate {
                    c.playback_rate = v.clamp(0.1, 10.0);
                }
            }
            if let Some(v) = patch.reversed {
                // Direction flip without an explicit source window (e.g. right-click "reverse"):
                // convert the new direction's anchor from the pre-flip consumption window, since
                // the non-anchored stored field may be stale and a bare boolean flip would jump.
                // Requests with explicit source_start/end (paste/import) use the caller's window.
                if c.reversed != v
                    && patch.source_start_sec.is_none()
                    && patch.source_end_sec.is_none()
                {
                    let rate = if c.playback_rate.is_finite() && c.playback_rate > 1e-6 {
                        c.playback_rate as f64
                    } else {
                        1.0
                    };
                    let span = c.length_sec.max(0.0) * rate;
                    let media_total = clip_source_media_duration_sec(c);
                    flip_direction_source_window(
                        v,
                        c.loop_enabled,
                        span,
                        media_total,
                        &mut c.source_start_sec,
                        &mut c.source_end_sec,
                    );
                }
                c.reversed = v;
            }
            if let Some(v) = patch.loop_enabled {
                c.loop_enabled = v;
            }
            // SnapOffset must stay in [0, length]. When trim/stretch changes the length without
            // a snap_offset, clamp the existing offset down, or an invisible "phantom snap
            // target" remains that other clips still snap to.
            match patch.snap_offset_sec {
                Some(v) if v.is_finite() => {
                    c.snap_offset_sec = v.clamp(0.0, c.length_sec.max(0.0));
                }
                _ if patch.length_sec.is_some() => {
                    c.snap_offset_sec = c.snap_offset_sec.clamp(0.0, c.length_sec.max(0.0));
                }
                _ => {}
            }
            if let Some(v) = patch.fade_in_sec {
                c.fade_in_sec = v.max(0.0);
            }
            if let Some(v) = patch.fade_out_sec {
                c.fade_out_sec = v.max(0.0);
            }
            if let Some(v) = patch.fade_in_shape {
                c.fade_in_shape = v;
            }
            if let Some(v) = patch.fade_out_shape {
                c.fade_out_shape = v;
            }
            if let Some(v) = patch.fade_in_dir {
                c.fade_in_dir = clamp_fade_dir(v);
            }
            if let Some(v) = patch.fade_out_dir {
                c.fade_out_dir = clamp_fade_dir(v);
            }
            if let Some(v) = patch.fade_in_s {
                c.fade_in_s = clamp_fade_dir(v);
            }
            if let Some(v) = patch.fade_out_s {
                c.fade_out_s = clamp_fade_dir(v);
            }
            if let Some(v) = patch.auto_fade_in_sec {
                c.auto_fade_in_sec = v.max(0.0);
            }
            if let Some(v) = patch.auto_fade_out_sec {
                c.auto_fade_out_sec = v.max(0.0);
            }
            if let Some(v) = patch.color {
                c.color = v;
            }
            if let Some(v) = patch.formant_morph {
                c.formant_morph = Some(v);
            }
            // Channel mode: write the active projection first (authoritative, like gain /
            // reversed), then spread per "sync all takes" below.
            if let Some(v) = patch.channel_mode {
                c.channel_mode = crate::channel_mode::TakeChannelMode::normalize_raw(v);
            }
            // "Sync edit all takes": content-level edits (source offset / rate / reverse / loop /
            // gain / channel mode) go to every take; container-level properties (position,
            // length, fades, color) stay clip-level.
            //
            // Source windows sync by relative shift: the patch's source_start/end is the active
            // take's **absolute** window, and writing it to other takes would erase their own
            // material position and window length. Take only the active "old -> new" shift,
            // scale it by each take's own rate and shift that take's window.
            if crate::config::sync_edits_across_takes() {
                let clip_rate_for_sync =
                    if c.clip_playback_rate.is_finite() && c.clip_playback_rate > 1e-6 {
                        c.clip_playback_rate
                    } else {
                        1.0
                    };
                let clip_len_for_sync = c.length_sec;
                let active_reversed = c.reversed;
                let active_idx = if c.takes.is_empty() {
                    None
                } else {
                    Some(c.active_take_index().min(c.takes.len() - 1))
                };
                let source_edited = content_sync_patch.source_start_sec.is_some()
                    || content_sync_patch.source_end_sec.is_some();
                let delta_start = c.source_start_sec - before_source_start_sec;
                let delta_end = c.source_end_sec - before_source_end_sec;
                let has_start = delta_start.abs() > 1e-9;
                let has_end = delta_end.abs() > 1e-9;
                let slip = has_start && has_end;
                /*
                 * Single-edge trim shift -> which timeline edge was dragged.
                 * true = left edge; false = right edge; None = no shift / no source-window
                 * edit. When reversed, source fields mirror the timeline edges (same mapping
                 * as the frontend `resolveTrimSourceWindow`).
                 */
                let trim_edge_left = if source_edited && !slip {
                    if has_start {
                        Some(!active_reversed)
                    } else if has_end {
                        Some(active_reversed)
                    } else {
                        None
                    }
                } else {
                    None
                };
                for (idx, take) in c.takes.iter_mut().enumerate() {
                    // The active take gets its authoritative value from `sync_take_from_flat`
                    // below; flipping it here would flip its window twice.
                    if Some(idx) == active_idx {
                        continue;
                    }
                    let take_reversed_before = take.reversed;
                    let take_loop_before = take.loop_enabled;
                    let take_rate_before =
                        if take.playback_rate.is_finite() && take.playback_rate > 1e-6 {
                            take.playback_rate
                        } else {
                            1.0
                        };
                    if let Some(v) = content_sync_patch.take_gain {
                        take.gain = crate::gain::clamp_take_gain(v);
                    }
                    if let Some(v) = content_sync_patch.playback_rate {
                        take.playback_rate =
                            (v.clamp(0.1, 10.0) / clip_rate_for_sync).clamp(0.1, 10.0);
                    }
                    if source_edited && (has_start || has_end) {
                        let ratio = (take_rate_before / before_active_take_rate) as f64;
                        if slip {
                            take.source_start_sec += delta_start * ratio;
                            take.source_end_sec += delta_end * ratio;
                        } else if let Some(edge_left) = trim_edge_left {
                            // Loop right-edge trim changes only the length: the phase anchor
                            // fixes the left content (same math as the frontend trim).
                            if !(take_loop_before && !edge_left) {
                                let delta = (if has_start { delta_start } else { delta_end })
                                    * ratio
                                    * if take_reversed_before == active_reversed {
                                        1.0
                                    } else {
                                        -1.0
                                    };
                                if edge_left {
                                    if take_reversed_before {
                                        take.source_end_sec += delta;
                                    } else {
                                        take.source_start_sec += delta;
                                    }
                                } else if take_reversed_before {
                                    take.source_start_sec += delta;
                                } else {
                                    take.source_end_sec += delta;
                                }
                            }
                        }
                        if take_loop_before {
                            if let Some(duration) = clip_take_media_duration_sec(take)
                                .filter(|duration| duration.is_finite() && *duration > 1e-9)
                            {
                                take.source_start_sec = take.source_start_sec.rem_euclid(duration);
                                take.source_end_sec = take.source_end_sec.rem_euclid(duration);
                            }
                        }
                    }
                    if let Some(v) = content_sync_patch.reversed {
                        // Same as the flat projection: on a direction flip convert each take's
                        // window/anchor by its **own** combined consumption rate so consumed
                        // content is unchanged (takes differ; a bare boolean flip is wrong).
                        if take_reversed_before != v && !source_edited {
                            flip_take_playback_direction(
                                take,
                                clip_len_for_sync,
                                clip_rate_for_sync as f64,
                            );
                        }
                        take.reversed = v;
                    }
                    if let Some(v) = content_sync_patch.loop_enabled {
                        take.loop_enabled = v;
                    }
                    if let Some(v) = content_sync_patch.channel_mode {
                        take.channel_mode = crate::channel_mode::TakeChannelMode::normalize_raw(v);
                    }
                }
            }
            /*
             * Repair a collapsed source window. It must run before `sync_take_from_flat`
             * (otherwise the take's collapsed value is written back to the clip) and on every
             * patch: it is one float comparison, and there is no single entry through which a
             * collapsed window gets written, so the common exit is the only safe place.
             */
            if c.normalize_source_window() {
                log::warn!(
                    "[clip] repaired a collapsed source window: id={} window=[{:.3},{:.3})",
                    c.id,
                    c.source_start_sec,
                    c.source_end_sec
                );
            }
            // The active projection is updated; write it back to the authoritative take.
            c.sync_take_from_flat();
            // An explicit channel-mode change stamps the "user decision" seal (auto scan never
            // rewrites it). It must come **after** `sync_take_from_flat`, which keeps the
            // existing record and would overwrite an earlier stamp.
            if patch.channel_mode.is_some() {
                let all_takes = crate::config::sync_edits_across_takes();
                c.seal_user_channel_mode(all_takes);
            }

            end_sec = Some(c.start_sec + c.length_sec);
        }

        if let Some(v) = end_sec {
            self.ensure_project_end_sec(v);
        }
    }

    pub fn patch_clips_state(&mut self, updates: &[BulkClipStatePatch]) {
        for update in updates {
            self.patch_clip_state(&update.clip_id, update.patch.clone());
        }
    }

    /// Repairs **all** collapsed source windows and returns the number fixed. Runs once when
    /// opening an old project (zero-width windows like `[99.211, 99.211)` are already on
    /// disk). Only clips are fixed, not takes: the clip window is the take's projection.
    pub fn normalize_clip_source_windows(&mut self) -> usize {
        let mut repaired = 0usize;
        for clip in &mut self.clips {
            if clip.normalize_source_window() {
                repaired = repaired.saturating_add(1);
            }
        }
        repaired
    }

    pub fn create_clips_bulk(&mut self, payload: &CreateClipsBulkPayload) -> Vec<String> {
        let mut created_clip_ids = Vec::with_capacity(payload.templates.len());

        for template in &payload.templates {
            let created_id = if let Some(source_clip_id) = template.source_clip_id.as_ref() {
                if let Some(source_clip) = self.clips.iter().find(|clip| clip.id == *source_clip_id)
                {
                    let mut duplicated = source_clip.clone();
                    duplicated.id = new_id("clip");
                    // After cloning, write the projection back to the take: runtime edits happen
                    // on the projection, and `normalize_takes()` would otherwise overwrite them
                    // with stale take data (e.g. recording auto-gain rolled back).
                    duplicated.sync_take_from_flat();
                    duplicated.remap_take_ids();
                    duplicated.group_id = None;
                    duplicated.track_id = template.track_id.clone();
                    duplicated.name = template.name.clone();
                    duplicated.start_sec = template.start_sec;
                    duplicated.length_sec = template.length_sec;
                    self.ensure_project_end_sec(duplicated.start_sec + duplicated.length_sec);
                    let created_id = duplicated.id.clone();
                    self.clips.push(duplicated);
                    created_id
                } else {
                    self.add_clip(
                        Some(template.track_id.clone()),
                        Some(template.name.clone()),
                        Some(template.start_sec),
                        Some(template.length_sec),
                        template.source_path.clone(),
                    )
                }
            } else {
                self.add_clip(
                    Some(template.track_id.clone()),
                    Some(template.name.clone()),
                    Some(template.start_sec),
                    Some(template.length_sec),
                    template.source_path.clone(),
                )
            };

            self.patch_clip_state(
                &created_id,
                ClipStatePatch {
                    name: Some(template.name.clone()),
                    start_sec: Some(template.start_sec),
                    length_sec: Some(template.length_sec),
                    // The template's `gain` is the take layer (`CreateClipTemplatePayload::gain`).
                    take_gain: template.gain,
                    item_gain: template.clip_gain,
                    muted: template.muted,
                    source_start_sec: template.source_start_sec,
                    source_end_sec: template.source_end_sec,
                    playback_rate: template.playback_rate,
                    clip_playback_rate: None,
                    reversed: template.reversed,
                    loop_enabled: template.loop_enabled,
                    snap_offset_sec: template.snap_offset_sec,
                    fade_in_sec: template.fade_in_sec,
                    fade_out_sec: template.fade_out_sec,
                    fade_in_shape: template.fade_in_shape,
                    fade_out_shape: template.fade_out_shape,
                    fade_in_dir: template.fade_in_dir,
                    fade_out_dir: template.fade_out_dir,
                    // The S parameter is a REAPER 7.81+ host axis; standalone templates lack it.
                    fade_in_s: None,
                    fade_out_s: None,
                    auto_fade_in_sec: template.auto_fade_in_sec,
                    auto_fade_out_sec: template.auto_fade_out_sec,
                    color: None,
                    formant_morph: None,
                    // Templates carry no channel mode; the command layer applies the import
                    // policy after deciding outside the lock (see create_clips_bulk).
                    channel_mode: None,
                    host_group_id: None,
                },
            );

            if let Some(linked_params) = template.linked_params.as_ref() {
                self.apply_linked_params_to_clip(&created_id, linked_params);
            }

            if template.midi_note_data.is_some() || template.midi_fill_gaps.is_some() {
                if let Some(clip) = self.clips.iter_mut().find(|c| c.id == created_id) {
                    if let Some(ref midi_data) = template.midi_note_data {
                        // Write the authoritative MIDI content (the legacy mirror is synced by
                        // set_pitch_reference_notes); editing only the projection and syncing
                        // would let fill_gaps drift with the struct copy.
                        clip.set_pitch_reference_notes(
                            midi_data.clone(),
                            template.midi_fill_gaps.unwrap_or(false),
                        );
                        clip.source_path = None;
                        clip.source_path_relative = None;
                        clip.color = "cyan".to_string();
                        clip.pitch_range = Some(PitchRange {
                            min: 0.0,
                            max: 127.0,
                        });
                    }
                }
            }

            created_clip_ids.push(created_id);
        }

        if payload.select_created_clips {
            self.selected_clip_id = created_clip_ids.first().cloned();
            if let Some(first_created_clip) = created_clip_ids
                .first()
                .and_then(|id| self.clips.iter().find(|clip| clip.id == *id))
            {
                self.selected_track_id = Some(first_created_clip.track_id.clone());
                self.playhead_sec = first_created_clip.start_sec;
            }
        }

        created_clip_ids
    }

    pub fn duplicate_clips_bulk(&mut self, payload: &DuplicateClipsBulkPayload) -> Vec<String> {
        let unique_source_ids: Vec<String> = {
            let mut seen = HashSet::new();
            payload
                .source_clip_ids
                .iter()
                .filter(|id| seen.insert((*id).clone()))
                .cloned()
                .collect()
        };
        let source_clips: Vec<Clip> = unique_source_ids
            .iter()
            .filter_map(|id| self.clips.iter().find(|clip| clip.id == *id).cloned())
            .collect();
        if source_clips.is_empty() {
            return Vec::new();
        }

        // Capture original group IDs before source_clips is consumed
        let original_group_ids: Vec<Option<String>> =
            source_clips.iter().map(|c| c.group_id.clone()).collect();

        let source_track_order = self
            .tracks
            .iter()
            .map(|track| track.id.clone())
            .collect::<Vec<_>>();
        let source_track_index_by_id = source_track_order
            .iter()
            .enumerate()
            .map(|(index, id)| (id.clone(), index))
            .collect::<HashMap<_, _>>();
        let ordered_source_track_ids = {
            let mut seen = HashSet::new();
            let mut track_ids = source_clips
                .iter()
                .filter_map(|clip| {
                    if seen.insert(clip.track_id.clone()) {
                        Some(clip.track_id.clone())
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>();
            track_ids.sort_by_key(|track_id| {
                source_track_index_by_id
                    .get(track_id)
                    .copied()
                    .unwrap_or(usize::MAX)
            });
            track_ids
        };

        let mut explicit_mapping = HashMap::new();
        if payload.place_on_selected_track {
            if let Some(selected_track_id) = self.selected_track_id.clone() {
                let track_order = self
                    .tracks
                    .iter()
                    .map(|track| track.id.clone())
                    .collect::<Vec<_>>();
                if let Some(selected_index) =
                    track_order.iter().position(|id| *id == selected_track_id)
                {
                    let needed_last_index =
                        selected_index + ordered_source_track_ids.len().saturating_sub(1);
                    while self.tracks.len() <= needed_last_index {
                        self.add_track(Some("Track".to_string()), None, None);
                    }

                    for (offset, source_track_id) in ordered_source_track_ids.iter().enumerate() {
                        if let Some(target_track) = self.tracks.get(selected_index + offset) {
                            explicit_mapping
                                .insert(source_track_id.clone(), target_track.id.clone());
                        }
                    }
                }
            }
        }

        let mut new_track_mapping = HashMap::new();
        if matches!(payload.track_mode, DuplicateClipsTrackMode::NewTracks) {
            for source_track_id in &ordered_source_track_ids {
                let new_track_id = self.add_track(Some("Track".to_string()), None, None);
                new_track_mapping.insert(source_track_id.clone(), new_track_id);
            }
        }

        // Pre-extract all source clips' linked param curves before changing any curve:
        // applying one copy writes into its target range, and serial "extract -> apply" would
        // let later extractions read overwritten values when ranges overlap.
        let mut linked_params_by_index: Vec<Option<LinkedParamCurvesPayload>> =
            Vec::with_capacity(source_clips.len());
        for source in &source_clips {
            let linked = if payload.copy_linked_params && source.length_sec > 0.0 {
                self.resolve_root_track_id(&source.track_id)
                    .and_then(|root_track_id| {
                        self.extract_linked_params_from_root_range(
                            &root_track_id,
                            source.start_sec,
                            source.length_sec,
                        )
                    })
            } else {
                None
            };
            linked_params_by_index.push(linked);
        }

        let mut created_clip_ids = Vec::new();
        for (source_index, source) in source_clips.into_iter().enumerate() {
            let target_track_id = if let Some(mapped) = explicit_mapping.get(&source.track_id) {
                mapped.clone()
            } else {
                match &payload.track_mode {
                    DuplicateClipsTrackMode::SameTrack => source.track_id.clone(),
                    DuplicateClipsTrackMode::OffsetTracks { offset } => {
                        let source_index = source_track_index_by_id
                            .get(&source.track_id)
                            .copied()
                            .unwrap_or(0) as i32;
                        let target_index = (source_index + *offset)
                            .clamp(0, self.tracks.len().saturating_sub(1) as i32)
                            as usize;
                        self.tracks
                            .get(target_index)
                            .map(|track| track.id.clone())
                            .unwrap_or_else(|| source.track_id.clone())
                    }
                    DuplicateClipsTrackMode::ExplicitMapping { mapping } => mapping
                        .get(&source.track_id)
                        .cloned()
                        .unwrap_or_else(|| source.track_id.clone()),
                    DuplicateClipsTrackMode::NewTracks => new_track_mapping
                        .get(&source.track_id)
                        .cloned()
                        .unwrap_or_else(|| source.track_id.clone()),
                }
            };

            let new_root_track_id = self.resolve_root_track_id(&target_track_id);
            let linked_params = linked_params_by_index[source_index].take();

            let mut duplicated = source.clone();
            duplicated.id = new_id("clip");
            // As in create_clips_bulk: write the active projection back to the take after
            // cloning so unsynced projection edits are not overwritten by stale take data.
            duplicated.sync_take_from_flat();
            duplicated.remap_take_ids();
            duplicated.track_id = target_track_id;
            duplicated.start_sec = (duplicated.start_sec + payload.delta_sec).max(0.0);
            if payload.rename_copies.unwrap_or(true) {
                duplicated.name = format!("{} Copy", duplicated.name);
            }
            self.ensure_project_end_sec(duplicated.start_sec + duplicated.length_sec);
            created_clip_ids.push(duplicated.id.clone());
            self.clips.push(duplicated.clone());

            if let (Some(linked_params), Some(new_root_track_id)) =
                (linked_params, new_root_track_id)
            {
                self.apply_linked_params_to_root_range(
                    &new_root_track_id,
                    duplicated.start_sec,
                    &linked_params,
                );
            }
        }

        // Remap group IDs: each original group gets a new unique group ID
        // so duplicates are in independent groups from the originals.
        {
            let mut group_remap: HashMap<String, String> = HashMap::new();
            for gid in original_group_ids.iter().flatten() {
                group_remap
                    .entry(gid.clone())
                    .or_insert_with(|| Uuid::new_v4().to_string());
            }
            if !group_remap.is_empty() {
                for clip in &mut self.clips {
                    if created_clip_ids.contains(&clip.id) {
                        if let Some(ref old_gid) = clip.group_id {
                            if let Some(new_gid) = group_remap.get(old_gid) {
                                clip.group_id = Some(new_gid.clone());
                            }
                        }
                    }
                }
            }
        }

        if payload.select_created_clips {
            self.selected_clip_id = created_clip_ids.first().cloned();
            if let Some(first_created_clip) = created_clip_ids
                .first()
                .and_then(|id| self.clips.iter().find(|clip| clip.id == *id))
            {
                self.selected_track_id = Some(first_created_clip.track_id.clone());
                self.playhead_sec = first_created_clip.start_sec;
            }
        }

        created_clip_ids
    }

    /// Assigns the SnapOffset to one of the two split parts by the marker's **absolute
    /// timeline position**: the part containing the marker inherits "marker - part start",
    /// the other gets 0; the right part wins (extend-overlap can move its start past the
    /// marker). Call only after both parts' **final geometry** is known: for plain
    /// `split_clip` the cut is final; for `split_clip_with_transition` call it after the
    /// transition has shifted the right start / extended the left end.
    fn assign_snap_offset_to_split(&mut self, left_id: &str, right_id: &str, marker_pos_sec: f64) {
        let Some(l_idx) = self.clips.iter().position(|c| c.id == left_id) else {
            return;
        };
        let Some(r_idx) = self.clips.iter().position(|c| c.id == right_id) else {
            return;
        };
        let m = marker_pos_sec.max(0.0);
        let (r_start, r_len) = {
            let r = &self.clips[r_idx];
            (r.start_sec, r.length_sec)
        };
        let (l_start, l_len) = {
            let l = &self.clips[l_idx];
            (l.start_sec, l.length_sec)
        };
        if m >= r_start - 1e-9 {
            self.clips[r_idx].snap_offset_sec = (m - r_start).min(r_len.max(0.0));
            self.clips[l_idx].snap_offset_sec = 0.0;
        } else {
            self.clips[l_idx].snap_offset_sec = (m - l_start).clamp(0.0, l_len.max(0.0));
            self.clips[r_idx].snap_offset_sec = 0.0;
        }
    }

    /// Whether the clip can be split at `split_sec` (changes no state). The command layer
    /// asks before `checkpoint_timeline` so a split on a clip edge leaves no empty undo step.
    /// The edge tolerance (`1e-6` s) must equal the one in `split_clip` and the frontend
    /// `SPLIT_EDGE_EPSILON_SEC`; this is the only backend implementation (see docs).
    pub fn can_split_at(&self, clip_id: &str, split_sec: f64) -> bool {
        let Some(clip) = self.clips.iter().find(|c| c.id == clip_id) else {
            return false;
        };
        if !split_sec.is_finite() {
            return false;
        }
        let start = clip.start_sec;
        let end = start + clip.length_sec;
        let split = split_sec.clamp(start, end);
        split > start + 1e-6 && split < end - 1e-6
    }

    pub fn split_clip(&mut self, clip_id: &str, split_sec: f64) -> Option<String> {
        let idx = self.clips.iter().position(|c| c.id == clip_id)?;

        // Splitting is container-level: regardless of "sync edit all takes", every take's
        // source window / MIDI content is cut to its side.
        let mut left = self.clips[idx].clone();
        // Write the latest active-projection edits back to their take first (keeps other
        // takes and the legacy direct-edit behavior).
        left.sync_take_from_flat();
        let start = left.start_sec;
        let end = start + left.length_sec;
        // NaN must be stopped here: `f64::clamp` returns NaN and both comparisons below are
        // false, so NaN would pass the edge test and create a NaN-length clip. This entry is
        // shared by the command layer and undo/redo, so the guard sits innermost.
        if !split_sec.is_finite() {
            return None;
        }
        let split = split_sec.clamp(start, end);
        if split <= start + 1e-6 || split >= end - 1e-6 {
            return None;
        }

        self.ensure_project_end_sec(end);

        let left_len = split - start;
        let right_len = end - split;
        let clip_rate = if left.clip_playback_rate.is_finite() && left.clip_playback_rate > 1e-6 {
            left.clip_playback_rate as f64
        } else {
            1.0
        };

        // The right side must derive from the same pre-split take snapshot, never from the
        // already rewritten left take.
        let source_clip = left.clone();

        left.length_sec = left_len;
        for take in &mut left.takes {
            split_clip_take_window(take, clip_rate, left_len, right_len, false);
        }

        // Fade semantics on split:
        // - fade-in is anchored to the original start, so only the left clip should keep it.
        // - fade-out is anchored to the original end, so only the right clip should keep it.
        // - New cut edges (left clip's right, right clip's left) inherit **no fades**, neither
        //   auto crossfade nor manual.
        left.fade_in_sec = left.fade_in_sec.min(left_len.max(0.0));
        left.fade_out_sec = 0.0;
        left.auto_fade_out_sec = 0.0;
        left.auto_fade_in_sec = left.auto_fade_in_sec.min(left_len.max(0.0));

        // SnapOffset ownership is resolved once both parts' final geometry is known.
        let marker_pos_sec = start + left.snap_offset_sec;

        let mut right = source_clip.clone();
        right.id = new_id("clip");
        right.remap_take_ids();
        right.start_sec = split;
        right.length_sec = right_len;
        right.fade_in_sec = 0.0;
        right.fade_out_sec = right.fade_out_sec.min(right_len.max(0.0));
        right.auto_fade_in_sec = 0.0;
        right.auto_fade_out_sec = right.auto_fade_out_sec.min(right_len.max(0.0));
        for take in &mut right.takes {
            split_clip_take_window(take, clip_rate, left_len, right_len, true);
        }

        // Propagate group_id to the split-off right clip
        right.group_id = left.group_id.clone();

        // Materialize the active take into the projection for existing render/edit consumers.
        left.normalize_takes();
        right.normalize_takes();
        self.clips[idx] = left;

        let right_id = right.id.clone();
        self.clips.push(right);
        self.assign_snap_offset_to_split(clip_id, &right_id, marker_pos_sec);
        Some(right_id)
    }

    /// Splits a clip, then applies fades or extend-overlap per the global "split transition".
    pub fn split_clip_with_transition(
        &mut self,
        clip_id: &str,
        split_sec: f64,
        opts: &SplitTransitionOptions,
    ) -> Option<String> {
        // Snapshot pre-split geometry and SnapOffset: extend-overlap moves the right start and
        // extends the left end, so SnapOffset ownership is recomputed from the **final
        // geometry** (overriding split_clip's cut-boundary pre-assignment).
        let (orig_start_sec, orig_snap_offset_sec) = {
            let c = self.clips.iter().find(|c| c.id == clip_id)?;
            (c.start_sec, c.snap_offset_sec)
        };
        let right_id = self.split_clip(clip_id, split_sec)?;
        let effective_duration_sec = match opts.duration_unit {
            SplitTransitionDurationUnit::Seconds => opts.duration_sec,
            SplitTransitionDurationUnit::Percent => {
                let left_len = self
                    .clips
                    .iter()
                    .find(|c| c.id == clip_id)
                    .map(|c| c.length_sec)
                    .unwrap_or(0.0);
                let right_len = self
                    .clips
                    .iter()
                    .find(|c| c.id == right_id)
                    .map(|c| c.length_sec)
                    .unwrap_or(0.0);
                (left_len + right_len) * opts.duration_percent / 100.0
            }
        };
        /*
         * Split transitions serve audio only. With a MIDI active take (MIDI take / legacy
         * pitch reference) fades and extend-overlap have nothing to act on and would leave
         * invisible fade/overlap geometry that makes neighbouring audio crossfade wrongly.
         * The split itself still happens; only the transition is skipped.
         */
        let midi_involved = [Some(clip_id), Some(right_id.as_str())]
            .into_iter()
            .flatten()
            .any(|id| {
                self.clips
                    .iter()
                    .find(|clip| clip.id == id)
                    .is_some_and(|clip| clip.midi_content_kind().is_some())
            });
        if opts.enabled
            && !midi_involved
            && effective_duration_sec.is_finite()
            && effective_duration_sec > 0.0
        {
            self.apply_split_transition(clip_id, &right_id, opts, effective_duration_sec);
        }

        // SnapOffset recompute: extend-overlap already moved the right start / left end;
        // reassign by the same rule on the final geometry (overrides split_clip's pre-assignment).
        let marker_pos_sec = orig_start_sec + orig_snap_offset_sec;
        self.assign_snap_offset_to_split(clip_id, &right_id, marker_pos_sec);
        Some(right_id)
    }

    fn apply_split_transition(
        &mut self,
        left_id: &str,
        right_id: &str,
        opts: &SplitTransitionOptions,
        duration_sec: f64,
    ) {
        let Some(left_idx) = self.clips.iter().position(|c| c.id == left_id) else {
            return;
        };
        let Some(right_idx) = self.clips.iter().position(|c| c.id == right_id) else {
            return;
        };

        let duration = duration_sec.max(0.0);
        if duration <= 0.0 {
            return;
        }

        // Fade-only mode creates "manual fades" at the cut (not following overlap). With
        // opts.curve=None ("keep") shape/dir are left untouched; otherwise the new preset is
        // written (including per-side default curvature).
        let set_manual_fade = |left: &mut Clip, right: &mut Clip, fade_len: f64| {
            left.fade_out_sec = fade_len.min(left.length_sec);
            right.fade_in_sec = fade_len.min(right.length_sec);
            left.auto_fade_out_sec = 0.0;
            right.auto_fade_in_sec = 0.0;
            if let Some((shape, dir_in, dir_out)) =
                opts.curve.as_deref().and_then(split_transition_curve_spec)
            {
                left.fade_out_shape = shape;
                left.fade_out_dir = dir_out;
                right.fade_in_shape = shape;
                right.fade_in_dir = dir_in;
            }
        };
        // Extend-overlap mode: the overlap crossfade goes into the "auto crossfade" length
        // (follows the overlap; zero once separated, manual fade restored).
        let set_auto_fade = |left: &mut Clip, right: &mut Clip, fade_len: f64| {
            left.auto_fade_out_sec = fade_len.min(left.length_sec);
            right.auto_fade_in_sec = fade_len.min(right.length_sec);
            left.fade_out_sec = 0.0;
            right.fade_in_sec = 0.0;
            if let Some((shape, dir_in, dir_out)) =
                opts.curve.as_deref().and_then(split_transition_curve_spec)
            {
                left.fade_out_shape = shape;
                left.fade_out_dir = dir_out;
                right.fade_in_shape = shape;
                right.fade_in_dir = dir_in;
            }
        };

        match opts.mode {
            SplitTransitionMode::FadeOnly => {
                let (left, right) = self.clips.split_at_mut(right_idx);
                set_manual_fade(&mut left[left_idx], &mut right[0], duration);
            }
            SplitTransitionMode::ExtendOverlap => {
                // Both clips extend outward by X, forming a 2X-second overlap. Source media is
                // not limiting (product decision: unbounded both ways); the render pipeline
                // fills beyond-source parts with silence. Only the timeline constraint remains
                // (the later clip cannot cross time 0).
                let left_rate = {
                    let left = &self.clips[left_idx];
                    if left.playback_rate.is_finite() && left.playback_rate > 0.0 {
                        left.playback_rate as f64
                    } else {
                        1.0
                    }
                };
                let left_grow = duration.max(0.0);

                let right_rate = {
                    let right = &self.clips[right_idx];
                    if right.playback_rate.is_finite() && right.playback_rate > 0.0 {
                        right.playback_rate as f64
                    } else {
                        1.0
                    }
                };
                let right_grow = duration.min(self.clips[right_idx].start_sec).max(0.0);

                let overlap_sec = left_grow + right_grow;
                if overlap_sec <= 0.0 {
                    return;
                }

                // Extend the earlier clip's end by left_grow and widen the source range so
                // content keeps its timeline position (like dragging the clip end). Loop clips
                // fill the extension by wrapping (source window unchanged); non-loop derive the
                // forward end / reversed start from the growth, beyond-media being silence.
                //
                // Same discipline as split: apply the same transform to every take's window by
                // its own combined rate (clip multiplier x take rate), or an inactive
                // reversed/loop take would be off by grow*rate seconds.
                {
                    let left = &mut self.clips[left_idx];
                    let clip_rate =
                        if left.clip_playback_rate.is_finite() && left.clip_playback_rate > 1e-6 {
                            left.clip_playback_rate as f64
                        } else {
                            1.0
                        };
                    let combined = |take_rate: f32| -> f64 {
                        let tr = if take_rate.is_finite() && take_rate > 1e-6 {
                            take_rate as f64
                        } else {
                            1.0
                        };
                        clip_rate * tr
                    };
                    left.length_sec += left_grow;
                    if !left.loop_enabled {
                        if left.reversed {
                            for take in &mut left.takes {
                                take.source_start_sec -= left_grow * combined(take.playback_rate);
                            }
                            left.source_start_sec -= left_grow * left_rate;
                        } else {
                            for take in &mut left.takes {
                                take.source_end_sec += left_grow * combined(take.playback_rate);
                            }
                            left.source_end_sec += left_grow * left_rate;
                        }
                    }
                    // The window is written on the active projection; write it back to the
                    // take now or later clone paths (copy/paste/merge) overwrite the extension.
                    left.sync_take_from_flat();
                }

                // Extend the later clip's start by right_grow and widen the source range.
                {
                    let media_dur = self.source_file_duration_sec(&self.clips[right_idx]);
                    // Loop anchor wrap: keep as is when the media duration is unknown.
                    let wrap_anchor = |value: f64| -> f64 {
                        match media_dur.filter(|d| d.is_finite() && *d > 1e-9) {
                            Some(d) => {
                                let m = value % d;
                                if m < 0.0 {
                                    m + d
                                } else {
                                    m
                                }
                            }
                            None => value,
                        }
                    };
                    let right = &mut self.clips[right_idx];
                    let clip_rate = if right.clip_playback_rate.is_finite()
                        && right.clip_playback_rate > 1e-6
                    {
                        right.clip_playback_rate as f64
                    } else {
                        1.0
                    };
                    let combined = |take_rate: f32| -> f64 {
                        let tr = if take_rate.is_finite() && take_rate > 1e-6 {
                            take_rate as f64
                        } else {
                            1.0
                        };
                        clip_rate * tr
                    };
                    right.start_sec = (right.start_sec - right_grow).max(0.0);
                    right.length_sec += right_grow;
                    if right.loop_enabled {
                        // Loop: growing the head without moving the window would re-consume from
                        // the old phase and misalign the crossfade. Move the anchor back along
                        // the consumption direction and wrap (forward subtract / reversed add) so
                        // content keeps its absolute timeline position, like the non-loop branch.
                        if right.reversed {
                            right.source_end_sec =
                                wrap_anchor(right.source_end_sec + right_grow * right_rate);
                        } else {
                            right.source_start_sec =
                                wrap_anchor(right.source_start_sec - right_grow * right_rate);
                        }
                        // Each take wraps at its own media duration.
                        for take in &mut right.takes {
                            let r = combined(take.playback_rate);
                            let take_media = clip_take_media_duration_sec(take)
                                .filter(|d| d.is_finite() && *d > 1e-9);
                            let take_wrap = |value: f64| -> f64 {
                                match take_media {
                                    Some(d) => {
                                        let m = value % d;
                                        if m < 0.0 {
                                            m + d
                                        } else {
                                            m
                                        }
                                    }
                                    None => value,
                                }
                            };
                            if right.reversed {
                                take.source_end_sec =
                                    take_wrap(take.source_end_sec + right_grow * r);
                            } else {
                                take.source_start_sec =
                                    take_wrap(take.source_start_sec - right_grow * r);
                            }
                        }
                    } else if right.reversed {
                        // Reversed non-loop: head extension pushes the anchor (source_end) past
                        // the media duration -> leading silence, no clamp. The window start is
                        // derived from the new anchor/length (stored fields == consumed window).
                        for take in &mut right.takes {
                            let r = combined(take.playback_rate);
                            take.source_end_sec += right_grow * r;
                            take.source_start_sec = take.source_end_sec - right.length_sec * r;
                        }
                        right.source_end_sec += right_grow * right_rate;
                        right.source_start_sec =
                            right.source_end_sec - right.length_sec * right_rate;
                    } else {
                        // Forward non-loop: head extension pushes the start below the media start
                        // -> leading silence (derived window), no clamp to 0; the end is derived
                        // too (stored fields == consumed window).
                        for take in &mut right.takes {
                            let r = combined(take.playback_rate);
                            take.source_start_sec -= right_grow * r;
                            take.source_end_sec = take.source_start_sec + right.length_sec * r;
                        }
                        right.source_start_sec -= right_grow * right_rate;
                        right.source_end_sec =
                            right.source_start_sec + right.length_sec * right_rate;
                    }
                    // As on the left: source-window changes must be written back to the take.
                    right.sync_take_from_flat();
                }

                if opts.overlap_fades {
                    let (left, right) = self.clips.split_at_mut(right_idx);
                    set_auto_fade(&mut left[left_idx], &mut right[0], overlap_sec);
                }
            }
        }

        if let Some(clip) = self.clips.get(left_idx) {
            self.ensure_project_end_sec(clip.start_sec + clip.length_sec);
        }
    }

    fn source_file_duration_sec(&self, clip: &Clip) -> Option<f64> {
        if let (Some(frames), Some(sample_rate)) = (clip.duration_frames, clip.source_sample_rate) {
            if sample_rate > 0 && frames > 0 {
                return Some(frames as f64 / sample_rate as f64);
            }
        }
        if let Some(duration) = clip.duration_sec {
            if duration.is_finite() && duration > 0.0 {
                return Some(duration);
            }
        }
        None
    }

    /// Split multiple clips at the same position.
    /// - Left halves keep the original group_id.
    /// - Right halves get a new group_id (per original group).
    /// - Unsplit clips in affected groups are assigned to left or right side by position.
    /// - Groups with fewer than 2 members after reassignment are dissolved.
    pub fn split_clips_at(&mut self, clip_ids: &[String], split_sec: f64) {
        self.split_clips_at_with_options(clip_ids, split_sec, None);
    }

    /// Like `split_clips_at`, applying the "split transition" setting to each split.
    pub fn split_clips_at_with_transition(
        &mut self,
        clip_ids: &[String],
        split_sec: f64,
        opts: &SplitTransitionOptions,
    ) {
        self.split_clips_at_with_options(clip_ids, split_sec, Some(opts));
    }

    fn split_clips_at_with_options(
        &mut self,
        clip_ids: &[String],
        split_sec: f64,
        opts: Option<&SplitTransitionOptions>,
    ) {
        // 1. Collect affected group IDs from input clips
        let affected_groups: HashSet<Option<String>> = clip_ids
            .iter()
            .filter_map(|cid| {
                self.clips
                    .iter()
                    .find(|c| c.id == *cid)
                    .map(|c| c.group_id.clone())
            })
            .collect();

        // 2. Record clip IDs before split
        let before_ids: HashSet<String> = self.clips.iter().map(|c| c.id.clone()).collect();

        // 3. Split each input clip
        for cid in clip_ids {
            if let Some(opts) = opts {
                let _ = self.split_clip_with_transition(cid, split_sec, opts);
            } else {
                let _ = self.split_clip(cid, split_sec);
            }
        }

        // 4. Identify newly created clip IDs (right halves)
        let new_ids: HashSet<String> = self
            .clips
            .iter()
            .map(|c| c.id.clone())
            .filter(|id| !before_ids.contains(id))
            .collect();

        if new_ids.is_empty() {
            return;
        }

        // 5. Generate the right-group UUID only for groups that **really split**. A cut point may
        //    be clamped outside its clip (None, no new clip); such groups must not migrate.
        //    Test: a clip added by this call appears in the group (the right half inherits the
        //    group id, see split_clip).
        let mut right_group_map: HashMap<String, Option<String>> = HashMap::new();
        for gid_opt in &affected_groups {
            let Some(ref gid) = gid_opt else { continue };
            let has_actual_split = self
                .clips
                .iter()
                .any(|clip| new_ids.contains(&clip.id) && clip.group_id.as_ref() == Some(gid));
            if has_actual_split {
                right_group_map.insert(gid.clone(), Some(new_id("group")));
            }
        }

        // 6. Right-side migration (split groups only): new right halves and unsplit members
        //    fully right of the cut join the new group; left members keep the old group.
        for (gid, new_gid) in &right_group_map {
            let Some(ref migrated_gid) = new_gid else {
                continue;
            };
            for clip in self.clips.iter_mut() {
                if clip.group_id.as_ref() != Some(gid) {
                    continue;
                }
                // New right halves and unsplit members fully right of the cut join the new group.
                if new_ids.contains(&clip.id) || clip.start_sec >= split_sec - 1e-6 {
                    clip.group_id = Some(migrated_gid.clone());
                }
            }
        }

        // 7. Dissolve single-member groups (only groups touched by this call). Only groups
        // newly created by this split dissolve; a user's original group that is left with one
        // member stays. Scan only the touched groups: a legitimate single-member original group
        // kept by an earlier split call must not be hit by a later global dissolve.
        let protected_original_groups: HashSet<&String> = affected_groups
            .iter()
            .filter_map(|gid_opt| gid_opt.as_ref())
            .collect();
        let mut involved_groups: HashSet<&String> = protected_original_groups.clone();
        for gid in right_group_map.values().flatten() {
            involved_groups.insert(gid);
        }
        let mut group_counts: HashMap<String, usize> = HashMap::new();
        for clip in &self.clips {
            if let Some(ref gid) = clip.group_id {
                *group_counts.entry(gid.clone()).or_default() += 1;
            }
        }

        for clip in &mut self.clips {
            if let Some(ref gid) = clip.group_id {
                if !involved_groups.contains(gid) {
                    continue;
                }
                if protected_original_groups.contains(gid) {
                    continue;
                }
                if group_counts.get(gid).copied().unwrap_or(0) < 2 {
                    clip.group_id = None;
                }
            }
        }
    }

    pub fn glue_clips(&mut self, clip_ids: &[String]) {
        if clip_ids.len() < 2 {
            return;
        }
        let mut selected: Vec<Clip> = self
            .clips
            .iter()
            .filter(|c| clip_ids.contains(&c.id))
            .cloned()
            .collect();
        if selected.len() < 2 {
            return;
        }
        let track_id = selected[0].track_id.clone();
        if selected.iter().any(|c| c.track_id != track_id) {
            return;
        }
        selected.sort_by(|a, b| a.start_sec.total_cmp(&b.start_sec));

        // Glue flow for pitch-reference blocks.
        let all_pitch = selected.iter().all(|c| c.has_pitch_source());
        if all_pitch {
            let original_ids: Vec<String> = clip_ids.to_vec();
            self.glue_pitch_clips(&selected, &original_ids);
            return;
        }

        let Some(first) = selected.first() else {
            return;
        };
        let start = first.start_sec;
        let end = selected
            .iter()
            .map(|c| c.start_sec + c.length_sec)
            .fold(start, f64::max);

        self.ensure_project_end_sec(end);

        let mut glued = first.clone();
        glued.id = new_id("clip");
        glued.group_id = None; // Glued clip starts a new identity, not part of any group
        glued.name = "Glued".to_string();
        glued.start_sec = start;
        glued.length_sec = (end - start).max(0.01);
        // Loop: whether or not baking succeeds, the glued result must not wrap by the first
        // clip's window (the failure fallback keeps first's window over the merged span, and
        // loop=true would repeat the first segment as fabricated content). The success path
        // resets it too; turn it off early here.
        glued.loop_enabled = false;

        // Render selected clips into one baked audio file so glue includes all selected data,
        // not only the first clip's source payload.
        let selected_id_set: HashSet<String> = selected.iter().map(|c| c.id.clone()).collect();

        let temp_glue_path = crate::temp_manager::hifishifter_temp_dir()
            .map(|dir| dir.join(format!("glue_{}.wav", Uuid::new_v4().simple())));

        if let Ok(glue_path) = temp_glue_path {
            let mut render_timeline = self.clone();
            render_timeline
                .clips
                .retain(|c| selected_id_set.contains(&c.id));

            for tr in &mut render_timeline.tracks {
                if tr.id == track_id {
                    tr.muted = false;
                    tr.solo = false;
                    tr.volume = 1.0;
                } else {
                    tr.muted = true;
                    tr.solo = false;
                    tr.volume = 0.0;
                }
            }

            let render_result = crate::mixdown::render_mixdown_to_file(
                &render_timeline,
                &glue_path,
                crate::mixdown::MixdownOptions {
                    sample_rate: 44_100,
                    start_sec: start,
                    end_sec: Some(end),
                    stretch: crate::time_stretch::resolved_external_stretch_algorithm(),
                    apply_pitch_edit: true,
                    // Glue baking is fixed to 32-bit float WAV (internal temp file).
                    output: crate::encode::OutputSpec::wav_32f(),
                    quality_preset: crate::mixdown::QualityPreset::Export,
                    cancel_flag: None,
                    progress: None,
                    cache_stats: None,
                    gain_scope: crate::gain::GainScope::AppOwned,
                },
            );

            if render_result.is_ok() {
                let info = try_read_wav_info(&glue_path, 4096);
                let rendered_duration_sec = info
                    .as_ref()
                    .map(|v| v.duration_sec)
                    .unwrap_or(glued.length_sec);

                glued.source_path = Some(glue_path.to_string_lossy().to_string());
                glued.duration_sec = Some(rendered_duration_sec);
                glued.duration_frames = info.as_ref().map(|v| v.total_frames);
                glued.source_sample_rate = info.as_ref().map(|v| v.sample_rate);
                glued.waveform_preview = info.map(|v| v.waveform_preview);
                glued.source_start_sec = 0.0;
                glued.source_end_sec = rendered_duration_sec;
                glued.playback_rate = 1.0;
                glued.reversed = false;
                // The result is a fully baked standalone source; Loop is meaningless, reset it.
                glued.loop_enabled = false;
                glued.gain = 1.0;
                glued.clip_gain = 1.0;
                glued.muted = false;
                glued.fade_in_sec = 0.0;
                glued.fade_out_sec = 0.0;
                glued.fade_in_shape = 0.0;
                glued.fade_out_shape = 0.0;
                glued.fade_in_dir = 0.0;
                glued.fade_out_dir = 0.0;
                glued.extra_curves = None;
                glued.extra_params = None;
                glued.pitch_range = Some(PitchRange {
                    min: -24.0,
                    max: 24.0,
                });
            } else {
                // Render failed: nothing references the half-written glue file; delete it.
                let _ = std::fs::remove_file(&glue_path);
            }
        }

        // The glue result is a "baked single-take new clip" (REAPER glue semantics): clear the
        // source takes and rebuild the only active take from the projection. Inherited inactive
        // takes would carry old windows over the merged geometry and play misaligned content.
        glued.takes.clear();
        glued.active_take_id = None;
        glued.sync_take_from_flat();
        self.clips.retain(|c| !clip_ids.contains(&c.id));
        self.clips.push(glued.clone());
        self.selected_clip_id = Some(glued.id);
    }

    /// Puts the selected audio blocks into one group.
    pub fn group_clips(&mut self, clip_ids: &[String]) {
        if clip_ids.len() < 2 {
            return;
        }
        let clip_id_set: HashSet<&str> = clip_ids.iter().map(|s| s.as_str()).collect();
        let group_id = Uuid::new_v4().to_string();
        for c in &mut self.clips {
            if clip_id_set.contains(c.id.as_str()) {
                c.group_id = Some(group_id.clone());
            }
        }
    }

    /// Removes the selected blocks from their groups; a group left with <= 1 member dissolves.
    pub fn ungroup_clips(&mut self, clip_ids: &[String]) {
        let clip_id_set: HashSet<&str> = clip_ids.iter().map(|s| s.as_str()).collect();

        let affected_groups: HashSet<String> = self
            .clips
            .iter()
            .filter(|c| clip_id_set.contains(c.id.as_str()) && c.group_id.is_some())
            .filter_map(|c| c.group_id.clone())
            .collect();

        if affected_groups.is_empty() {
            return;
        }

        for c in &mut self.clips {
            if clip_id_set.contains(c.id.as_str()) {
                c.group_id = None;
            }
        }

        for gid in &affected_groups {
            let count = self
                .clips
                .iter()
                .filter(|c| c.group_id.as_deref() == Some(gid.as_str()))
                .count();
            if count <= 1 {
                for c in &mut self.clips {
                    if c.group_id.as_deref() == Some(gid.as_str()) {
                        c.group_id = None;
                    }
                }
                self.disabled_group_ids.remove(gid);
            }
        }
    }

    /// Toggles a group's disabled state; returns the new state (true = disabled).
    pub fn toggle_group_disabled(&mut self, group_id: &str) -> bool {
        if self.disabled_group_ids.contains(group_id) {
            self.disabled_group_ids.remove(group_id);
            false
        } else {
            self.disabled_group_ids.insert(group_id.to_string());
            true
        }
    }

    /// Converts regular audio blocks to pitch-reference blocks: original pitch data becomes
    /// `midi_note_data` and `source_path` is cleared.
    pub fn convert_clips_to_pitch_reference(&mut self, clip_ids: &[String]) {
        let fp_ms = default_frame_period_ms();
        let fp_sec = fp_ms / 1000.0;

        for clip_id in clip_ids {
            let clip = match self.clips.iter().find(|c| c.id == *clip_id) {
                Some(c) => c,
                None => continue,
            };

            // Skip existing pitch references (a plain MIDI take has content but is not one).
            if clip.has_pitch_source() {
                continue;
            }

            // Ownership check only: a clip with no root track is in no renderable root group,
            // so write no notes for it (the content key no longer needs the root).
            if self.resolve_root_track_id(&clip.track_id).is_none() {
                continue;
            }

            let pitch_midi: Vec<f32> = match crate::pitch_clip::compute_clip_pitch_midi(clip, fp_ms)
            {
                Some(curve) if !curve.is_empty() => curve,
                _ => continue,
            };

            // Convert the pitch curve to midiNoteData (merging adjacent equal notes).
            //
            // The curve is in the **timeline domain** while notes must be stored in the **source
            // domain** (invariant PN), so write back with the same mapping as
            // `update_pitch_reference_from_track_params`; otherwise clips with rate / reverse /
            // loop get a pitch line in the wrong domain and misalign at window intersection.
            let midi_notes = Self::pitch_curve_to_midi_notes(&pitch_midi, fp_sec, clip.length_sec);
            let (src_start, src_end, loop_cycle) = midi_remap_context(clip);
            let midi_notes = Self::remap_midi_note_times(
                midi_notes,
                clip.length_sec,
                src_start,
                src_end,
                clip.playback_rate,
                clip.reversed,
                loop_cycle,
            );

            if let Some(clip) = self.clips.iter_mut().find(|c| c.id == *clip_id) {
                clip.set_pitch_reference_notes(midi_notes, true);
                clip.source_path = None;
                clip.source_path_relative = None;
                clip.duration_sec = None;
                clip.duration_frames = None;
                clip.waveform_preview = None;
                clip.color = "cyan".to_string();
                clip.pitch_range = Some(PitchRange {
                    min: 0.0,
                    max: 127.0,
                });
                // The audio -> MIDI replacement is written on the projection; write it back to
                // the take or the old audio source_path resurrects on clone/switch.
                clip.sync_take_from_flat();
                // The result is a single-take pitch-reference block derived from the audible
                // content (like glue): clear the source takes and rebuild the only active take,
                // or switching takes would materialize the old audio again.
                clip.takes.clear();
                clip.active_take_id = None;
                clip.sync_take_from_flat();
            }
        }
    }

    /// Updates the selected pitch-reference blocks' `midi_note_data` from the track's
    /// `pitch_edit` curve in range; unedited frames (0) fall back to the clip's existing
    /// notes. Handles stretch (playback_rate) and reverse time mapping.
    pub fn update_pitch_reference_from_track_params(&mut self, clip_ids: &[String]) {
        let fp = self.frame_period_ms();
        let fp_sec = fp / 1000.0;

        // Collect per-clip info first to avoid overlapping shared and mutable borrows.
        struct ClipMeta {
            clip_id: String,
            root: String,
            start_sec: f64,
            length_sec: f64,
            playback_rate: f32,
            reversed: bool,
            /// Loop wrap: (period D, forward anchor, reversed anchor end); None = no loop.
            loop_cycle: Option<(f64, f64, f64)>,
            src_start: f64,
            src_end: f64,
            original_midi: Option<Vec<MidiNoteEvent>>,
        }

        let clip_infos: Vec<ClipMeta> = clip_ids
            .iter()
            .filter_map(|clip_id| {
                let clip = self.clips.iter().find(|c| c.id == *clip_id)?;
                let original_midi = clip.pitch_source_notes()?;
                let root = self.resolve_root_track_id(&clip.track_id)?;
                // The source-domain context is shared with the conversion path so both note
                // writers use one coordinate system.
                let (src_start, src_end, loop_cycle) = midi_remap_context(clip);
                Some(ClipMeta {
                    clip_id: clip_id.clone(),
                    root,
                    start_sec: clip.start_sec,
                    length_sec: clip.length_sec,
                    playback_rate: clip.playback_rate,
                    reversed: clip.reversed,
                    loop_cycle,
                    src_start,
                    src_end,
                    original_midi: Some(original_midi),
                })
            })
            .collect();

        for info in &clip_infos {
            // Step 1: build the fallback pitch curve from the clip's existing midi_note_data.
            let fallback_curve = Self::build_fallback_pitch_from_midi(
                info.length_sec,
                fp,
                info.original_midi.as_deref().unwrap_or(&[]),
                info.playback_rate,
                info.reversed,
                info.src_start,
                info.src_end,
                info.loop_cycle,
            );

            self.ensure_params_for_root(&info.root);

            let entry = match self.params_by_root_track.get(&info.root) {
                Some(e) => e,
                None => continue,
            };

            let (start_frame, end_frame) =
                crate::frame_grid::clip_frame_window(info.start_sec, info.length_sec, fp);

            let extracted: Vec<f32> = entry
                .pitch_edit
                .get(start_frame..end_frame)
                .unwrap_or(&[])
                .to_vec();

            if extracted.is_empty() {
                continue;
            }

            // Step 3: merge pitch_edit with the fallback (pitch_edit <= 0 = unedited/invalid).
            let merged: Vec<f32> = extracted
                .iter()
                .enumerate()
                .map(|(i, &e)| {
                    if e > 0.0 {
                        e
                    } else {
                        fallback_curve.get(i).copied().unwrap_or(0.0)
                    }
                })
                .collect();

            let midi_notes = Self::pitch_curve_to_midi_notes(&merged, fp_sec, info.length_sec);

            let remapped = Self::remap_midi_note_times(
                midi_notes,
                info.length_sec,
                info.src_start,
                info.src_end,
                info.playback_rate,
                info.reversed,
                info.loop_cycle,
            );

            // Step 6: write back to the clip and recompute pitch_range.
            if let Some(clip) = self.clips.iter_mut().find(|c| c.id == info.clip_id) {
                let min_note = remapped.iter().fold(127.0f32, |m, n| m.min(n.note));
                let max_note = remapped.iter().fold(0.0f32, |m, n| m.max(n.note));
                let padding = 2.0f32;
                clip.pitch_range = Some(PitchRange {
                    min: (min_note - padding).max(0.0),
                    max: (max_note + padding).min(127.0),
                });
                clip.set_pitch_reference_notes(remapped, true);
                clip.pitch_range = Some(PitchRange {
                    min: (min_note - padding).max(0.0),
                    max: (max_note + padding).min(127.0),
                });
            }
        }

        // Step 7: reassemble pitch_orig / pitch_edit for every affected root track.
        let roots: std::collections::HashSet<&str> =
            clip_infos.iter().map(|info| info.root.as_str()).collect();
        for root in &roots {
            // Assembly has one entry (`crate::editor::pitch_ledger`): curve, content key and
            // layout key are computed and written by the same function.
            let Some(assembly) = crate::editor::pitch_ledger::assemble(self, root) else {
                continue;
            };
            self.ensure_params_for_root(root);
            if let Some(entry) = self.params_by_root_track.get_mut(*root) {
                crate::editor::pitch_ledger::apply_assembled_pitch(entry, &assembly.baseline);
                entry.has_pitch_adjustment_active = assembly.has_pitch_adjustment;
            }
        }
    }

    /// Builds the fallback pitch curve (MIDI note numbers) over the clip length from
    /// midi_note_data, with the same time mapping as the MIDI clip path in
    /// `assemble_pitch_orig_from_cache`. With loop enabled, notes wrap at the media duration D
    /// (like the audio floor_mod; a pure MIDI clip has no media, so D is the window span).
    /// `loop_cycle = Some((D, forward anchor, reversed anchor end))`; None = non-loop.
    pub(super) fn build_fallback_pitch_from_midi(
        length_sec: f64,
        fp: f64,
        midi_notes: &[MidiNoteEvent],
        playback_rate: f32,
        reversed: bool,
        src_start: f64,
        src_end: f64,
        loop_cycle: Option<(f64, f64, f64)>,
    ) -> Vec<f32> {
        let fp_sec = fp / 1000.0;
        let total_frames = ((length_sec.max(0.0) * 1000.0) / fp).ceil().max(1.0) as usize;
        let mut curve = vec![0.0f32; total_frames];
        let pr = if playback_rate.is_finite() && playback_rate > 0.0 {
            playback_rate as f64
        } else {
            1.0
        };
        let src_total = src_end - src_start;

        for note in midi_notes {
            let note_value = note.note;

            // Loop: place by wrapping at the media duration (no window-based visibility filter:
            // a split's wrapped window has start > end and would flag every note out of range).
            if let Some((cycle_src_sec, fwd_anchor, rev_anchor_end)) = loop_cycle {
                if let Some(placement) = crate::state::place_note_occurrence_frames(
                    reversed,
                    playback_rate as f64,
                    fp,
                    fwd_anchor,
                    rev_anchor_end,
                    cycle_src_sec,
                    note.start_sec,
                    note.end_sec,
                ) {
                    for (write_start, write_end) in placement.write_ranges(total_frames) {
                        for f in write_start..write_end {
                            if note_value > curve[f] || curve[f] <= 0.0 {
                                curve[f] = note_value;
                            }
                        }
                    }
                    continue;
                }
            }

            let rel_start = (note.start_sec - src_start).max(0.0);
            let rel_end = (note.end_sec - src_start).min(src_total);
            if rel_end <= rel_start {
                continue;
            }

            let (eff_start, eff_end) = if reversed {
                (
                    (src_total - rel_end).max(0.0),
                    (src_total - rel_start).min(src_total),
                )
            } else {
                (rel_start, rel_end)
            };
            if eff_end <= eff_start {
                continue;
            }

            let frame_start = ((eff_start / pr) / fp_sec).round() as usize;
            let frame_end_raw = (eff_end / pr) / fp_sec;
            let frame_end_raw = frame_end_raw.round() as usize;
            {
                // Non-loop: single write (loop is handled by the placement branch above).
                let frame_end = frame_end_raw.min(total_frames);
                if frame_start < frame_end {
                    for f in frame_start..frame_end {
                        if note_value > curve[f] || curve[f] <= 0.0 {
                            curve[f] = note_value;
                        }
                    }
                }
            }
        }

        curve
    }

    /// Remaps the "extraction time" coordinates from pitch_curve_to_midi_notes to source-time
    /// for stretch (playback_rate) and reverse. With loop (`loop_cycle = Some((D, forward
    /// anchor, reversed anchor end))`) extraction time maps into the media-file domain
    /// `[0, D)` via the audio floor_mod anchor:
    ///   forward  s(proj) = floor_mod(source_start + proj*rate, D)
    ///   reversed s(proj) = floor_mod(min(source_end, D) - proj*rate, D)
    /// Notes crossing the wrap boundary are split so stored coordinates stay in [0, D), the
    /// same system as assemble / emit / build_fallback. Non-loop keeps the window mapping.
    fn remap_midi_note_times(
        notes: Vec<MidiNoteEvent>,
        length_sec: f64,
        src_start: f64,
        src_end: f64,
        playback_rate: f32,
        reversed: bool,
        loop_cycle: Option<(f64, f64, f64)>,
    ) -> Vec<MidiNoteEvent> {
        let mut out: Vec<MidiNoteEvent> = Vec::with_capacity(notes.len());
        // Sanitize the rate first (non-finite / tiny -> 1.0); the loop branch uses it too, so
        // NaN / negative rates do not map notes to garbage that is silently dropped.
        let pr = if playback_rate.is_finite() && playback_rate > 0.0 {
            playback_rate as f64
        } else {
            1.0
        };

        for note in notes {
            let proj_start = note.start_sec; // extraction time (project time from clip start)
            let proj_end = note.end_sec;

            if let Some((cycle, fwd_anchor, rev_anchor_end)) = loop_cycle {
                if !reversed {
                    // Forward: v = anchor + consumed, modulo D gives the file-domain coordinate.
                    let v_start = proj_start * pr + fwd_anchor;
                    let v_end = proj_end * pr + fwd_anchor;
                    for (s, e) in split_range_into_periods(v_start, v_end, cycle) {
                        out.push(MidiNoteEvent {
                            start_sec: s,
                            end_sec: e,
                            ..note
                        });
                    }
                } else {
                    // Reversed: w = reversed anchor - consumed, modulo D gives the coordinate.
                    let w_lo = rev_anchor_end - proj_end * pr;
                    let w_hi = rev_anchor_end - proj_start * pr;
                    for (s, e) in split_range_into_periods(w_lo, w_hi, cycle) {
                        out.push(MidiNoteEvent {
                            start_sec: s,
                            end_sec: e,
                            ..note
                        });
                    }
                }
                continue;
            }

            let src_total = src_end - src_start;

            let (new_start, new_end) = if reversed {
                let eff_start = (length_sec - proj_end) * pr;
                let eff_end = (length_sec - proj_start) * pr;
                let src_note_start = (src_total - eff_end).max(0.0);
                let src_note_end = (src_total - eff_start).min(src_total);
                (src_note_start + src_start, src_note_end + src_start)
            } else {
                (proj_start * pr + src_start, proj_end * pr + src_start)
            };

            out.push(MidiNoteEvent {
                start_sec: new_start,
                end_sec: new_end,
                ..note
            });
        }

        out
    }

    /// Converts a pitch curve (MIDI note numbers) to `MidiNoteEvent`s using the raw float
    /// pitch (no semitone quantization); adjacent frames with a tiny difference merge.
    fn pitch_curve_to_midi_notes(
        curve: &[f32],
        frame_period_sec: f64,
        _total_length_sec: f64,
    ) -> Vec<MidiNoteEvent> {
        if curve.is_empty() {
            return vec![];
        }

        let mut notes: Vec<MidiNoteEvent> = Vec::new();
        let mut seg_start_frame: usize = 0;
        let mut current_note: f32 = curve[0];

        for i in 1..curve.len() {
            let note: f32 = curve[i];
            // Start a new segment only when the pitch differs by more than 0.001 semitone.
            if (note - current_note).abs() > 0.001 {
                let start_sec = seg_start_frame as f64 * frame_period_sec;
                let end_sec = i as f64 * frame_period_sec;
                notes.push(MidiNoteEvent {
                    start_sec,
                    end_sec,
                    note: current_note,
                    velocity: 100,
                    channel: 0,
                    muted: false,
                    release_velocity: 0,
                });
                seg_start_frame = i;
                current_note = note;
            }
        }

        let end_sec = curve.len() as f64 * frame_period_sec;
        notes.push(MidiNoteEvent {
            start_sec: seg_start_frame as f64 * frame_period_sec,
            end_sec,
            note: current_note,
            velocity: 100,
            channel: 0,
            muted: false,
            release_velocity: 0,
        });

        notes
    }

    /// Glues pitch-reference blocks: merges the `midi_note_data` of several blocks on one
    /// track, filling gaps with empty pitch, into a new block.
    fn glue_pitch_clips(&mut self, selected: &[Clip], original_clip_ids: &[String]) {
        let start = selected.first().map(|c| c.start_sec).unwrap_or(0.0);
        let end = selected
            .iter()
            .map(|c| c.start_sec + c.length_sec)
            .fold(start, f64::max);
        let length = (end - start).max(0.01);

        self.ensure_project_end_sec(end);

        let mut merged_notes: Vec<MidiNoteEvent> = Vec::new();
        for clip in selected {
            let offset = clip.start_sec - start;
            if let Some(notes) = clip.pitch_source_notes() {
                for note in notes {
                    merged_notes.push(MidiNoteEvent {
                        start_sec: note.start_sec + offset,
                        end_sec: note.end_sec + offset,
                        note: note.note,
                        velocity: note.velocity,
                        channel: note.channel,
                        muted: note.muted,
                        release_velocity: note.release_velocity,
                    });
                }
            }
        }

        merged_notes.sort_by(|a, b| {
            a.start_sec
                .partial_cmp(&b.start_sec)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        // Fill gaps: insert a rest note between consecutive notes with a gap.
        let mut filled_notes: Vec<MidiNoteEvent> = Vec::new();
        let mut cursor = 0.0f64;
        for note in &merged_notes {
            if note.start_sec > cursor + 0.001 {
                // Gap > 1 ms: insert a rest note.
                filled_notes.push(MidiNoteEvent {
                    start_sec: cursor,
                    end_sec: note.start_sec,
                    note: 0.0, // rest
                    velocity: 0,
                    channel: 0,
                    muted: false,
                    release_velocity: 0,
                });
            }
            filled_notes.push(*note);
            cursor = note.end_sec;
        }

        // Also insert a rest for any remaining space at the end.
        if cursor < length - 0.001 {
            filled_notes.push(MidiNoteEvent {
                start_sec: cursor,
                end_sec: length,
                note: 0.0,
                velocity: 0,
                channel: 0,
                muted: false,
                release_velocity: 0,
            });
        }

        let mut glued = selected[0].clone();
        glued.id = new_id("clip");
        glued.name = "Glued".to_string();
        glued.start_sec = start;
        glued.length_sec = length;
        glued.set_pitch_reference_notes(filled_notes, true);
        glued.color = "cyan".to_string();
        glued.source_path = None;
        glued.source_path_relative = None;
        // Reset source trim and playback params so midiNoteData maps fully onto the clip timeline.
        glued.source_start_sec = 0.0;
        glued.source_end_sec = length;
        glued.playback_rate = 1.0;
        glued.reversed = false;
        // Notes already fill the glued span (rests included); loop wrapping is meaningless.
        glued.loop_enabled = false;
        glued.duration_sec = None;
        glued.duration_frames = None;
        glued.waveform_preview = None;
        glued.pitch_range = Some(PitchRange {
            min: 0.0,
            max: 127.0,
        });

        // As with audio glue: the result is a single-take clip; clear the inherited takes.
        glued.takes.clear();
        glued.active_take_id = None;
        glued.sync_take_from_flat();
        self.clips.retain(|c| !original_clip_ids.contains(&c.id));
        self.clips.push(glued.clone());
        self.selected_clip_id = Some(glued.id);
    }

    pub fn select_clip(&mut self, clip_id: Option<String>) {
        match clip_id {
            None => self.selected_clip_id = None,
            Some(id) => {
                if let Some(track_id) = self
                    .clips
                    .iter()
                    .find(|c| c.id == id)
                    .map(|c| c.track_id.clone())
                {
                    self.selected_clip_id = Some(id);
                    self.selected_track_id = Some(track_id);
                }
            }
        }
    }

    /// Imports a media file as a new clip. `channel_decision` is precomputed by the caller
    /// **outside the lock** (see `crate::channel_policy::precompute_decision`); never decode
    /// audio here. `ChannelResolution::NOOP` writes nothing. `display_name` is the clip's
    /// **display name** (`None` falls back to the disk file name): drag-drop imports use
    /// `import_<uuid>.wav` on disk but users should see `01.wav`.
    pub fn import_audio_item(
        &mut self,
        audio_path: &str,
        track_id: Option<String>,
        start_sec: Option<f64>,
        channel_decision: crate::channel_policy::ChannelResolution,
        display_name: Option<&str>,
    ) -> String {
        let name = display_name
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                Path::new(audio_path)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Audio")
                    .to_string()
            });

        let mut duration_sec: Option<f64> = None;
        let mut duration_frames: Option<u64> = None;
        let mut source_sample_rate: Option<u32> = None;
        let mut waveform_preview: Option<Vec<f32>> = None;

        // Video imports get an O(1) header probe only (no full decode on the import thread);
        // the frontend requests waveform peaks on demand.
        let is_video_source = crate::media::is_video_extension(Path::new(audio_path));
        let import_info = if is_video_source {
            crate::audio_utils::try_read_audio_header_only(Path::new(audio_path))
        } else {
            crate::audio_utils::try_read_wav_info(Path::new(audio_path), 4096)
        };

        match import_info {
            Some(info) => {
                if crate::log_policy::probes_enabled() {
                    let mut max_amp = 0.0f32;
                    for &v in info.waveform_preview.iter() {
                        if v.is_finite() {
                            max_amp = max_amp.max(v.abs());
                        }
                    }
                    let head: Vec<String> = info
                        .waveform_preview
                        .iter()
                        .take(8)
                        .map(|v| format!("{:.4}", v))
                        .collect();
                    log::warn!(
                        "import_audio_item: audio_info ok: total_frames={}, sample_rate={}, duration_sec={:.6}, preview_len={}, preview_max={:.4}, preview_head=[{}]",
                        info.total_frames,
                        info.sample_rate,
                        info.duration_sec,
                        info.waveform_preview.len(),
                        max_amp,
                        head.join(", ")
                    );
                }
                duration_sec = Some(info.duration_sec);
                duration_frames = Some(info.total_frames);
                source_sample_rate = Some(info.sample_rate);
                waveform_preview = Some(info.waveform_preview);
            }
            None => {
                if crate::log_policy::probes_enabled() {
                    let exists = Path::new(audio_path).exists();
                    log::error!(
                        "import_audio_item: audio_info FAILED: path_exists={} path={}",
                        exists,
                        audio_path
                    );
                }
            }
        }

        // Compute length_sec from exact frames (seconds directly, independent of BPM).
        let computed_length_sec =
            if let (Some(frames), Some(sr)) = (duration_frames, source_sample_rate) {
                frames as f64 / sr as f64
            } else {
                duration_sec.unwrap_or(4.0)
            };

        let clip_id = self.add_clip(
            track_id,
            Some(name),
            start_sec,
            Some(computed_length_sec),
            Some(audio_path.to_string()),
        );

        // DEBUG: print key parameters of the imported clip.
        if crate::log_policy::probes_enabled() {
            log::warn!(
                "import_audio_item: clip created: clip_id={}, duration_frames={:?}, sample_rate={:?}, computed_length_sec={:.6}",
                &clip_id[..8.min(clip_id.len())],
                duration_frames,
                source_sample_rate,
                computed_length_sec
            );
        }

        if let Some(c) = self.clips.iter_mut().find(|c| c.id == clip_id) {
            c.duration_sec = duration_sec;
            c.duration_frames = duration_frames;
            c.source_sample_rate = source_sample_rate;
            c.waveform_preview = waveform_preview;
            // File metadata + fingerprint were filled by add_clip -> populate_clip_file_metadata;
            // only audio info like waveform_preview must be persisted here. Projection fields
            // are overwritten directly, so write them back to the take or its old metadata
            // flows back on the next normalize/sync (e.g. video header-only probe vs the full
            // decode inside add_clip).
            c.sync_take_from_flat();
            // Import channel policy (decided outside the lock): fold "fake stereo" to mono and
            // record the decision (unreadable ones are marked for retry by the background scan).
            // `apply_resolution` is free and never decodes under the lock.
            if let Some(take) = c.takes.first_mut() {
                if crate::channel_policy::apply_resolution(take, channel_decision).mode_changed {
                    let take = take.clone();
                    take.apply_to_clip(c);
                }
            }
        }
        clip_id
    }

    /// Replaces the target clip's source media with a new file. Only the **active take's**
    /// media is replaced (written on the projection, then synced back); inactive takes keep
    /// their old sources, matching the "compare different material across takes" use.
    /// Replacing all takes is destructive and would need its own command.
    pub fn replace_clip_sources(
        &mut self,
        clip_ids: &[String],
        new_source_path: &str,
        replace_same_source: bool,
    ) -> usize {
        if clip_ids.is_empty() || new_source_path.trim().is_empty() {
            return 0;
        }

        let target_id_set: HashSet<&str> = clip_ids.iter().map(|id| id.as_str()).collect();
        let mut old_source_set: HashSet<String> = HashSet::new();
        for clip in &self.clips {
            if target_id_set.contains(clip.id.as_str()) {
                if let Some(path) = clip.source_path.as_ref() {
                    old_source_set.insert(path.clone());
                }
            }
        }

        // Header info of the target file. WAV goes through hound (waveform preview too);
        // `try_read_wav_info` only knows WAV and returns all None otherwise (the clip would
        // lose its duration and render with a 4 s fallback), so add an O(1) container probe,
        // same as the import path.
        let wav_info = try_read_wav_info(Path::new(new_source_path), 4096);
        let container_header = if wav_info.is_some() {
            None
        } else {
            crate::audio_utils::try_read_audio_header_only(Path::new(new_source_path))
        };
        let duration_sec = wav_info
            .as_ref()
            .map(|v| v.duration_sec)
            .or_else(|| container_header.as_ref().map(|v| v.duration_sec));
        let duration_frames = wav_info
            .as_ref()
            .map(|v| v.total_frames)
            .or_else(|| container_header.as_ref().map(|v| v.total_frames));
        let source_sample_rate = wav_info
            .as_ref()
            .map(|v| v.sample_rate)
            .or_else(|| container_header.as_ref().map(|v| v.sample_rate));
        let new_channels = wav_info
            .as_ref()
            .map(|v| v.channels)
            .or_else(|| container_header.as_ref().map(|v| v.channels))
            .filter(|channels| *channels > 0);
        let waveform_preview = wav_info.map(|v| v.waveform_preview);

        let new_meta = std::fs::metadata(new_source_path).ok();
        let new_mtime = new_meta
            .as_ref()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs());
        let new_size = new_meta.as_ref().map(|m| m.len());
        let new_fp = crate::audio_utils::compute_file_fingerprint(Path::new(new_source_path));
        if new_fp.is_none() {
            log::warn!(
                "[replace_clip_sources] WARNING: compute_file_fingerprint failed for path={} (file may be locked), keeping old fingerprint",
                new_source_path
            );
        }

        let mut changed = 0usize;
        for clip in &mut self.clips {
            let direct_match = target_id_set.contains(clip.id.as_str());
            let same_source_match = replace_same_source
                && clip
                    .source_path
                    .as_ref()
                    .map(|p| old_source_set.contains(p))
                    .unwrap_or(false);

            if !direct_match && !same_source_match {
                continue;
            }

            clip.source_path = Some(new_source_path.to_string());
            clip.source_path_relative = None;
            clip.duration_sec = duration_sec;
            clip.duration_frames = duration_frames;
            clip.source_sample_rate = source_sample_rate;
            clip.source_file_mtime = new_mtime;
            clip.source_file_size = new_size;
            if let Some(fp) = new_fp {
                clip.source_file_fingerprint = Some(fp);
            }
            // The channel count must switch to the **new file's**: the old one would pollute
            // downstream `effective_channels` via the projection and get the fan-out wrong.
            clip.source_channels = new_channels;
            clip.waveform_preview = waveform_preview.clone();
            clip.sync_take_from_flat();
            // The decision record must be invalidated: it holds the **old file's** context
            // (fingerprint / ranges). Clearing lets the recoverable scan re-decide under the
            // current policy (relinking used to bypass channel decisions entirely).
            for take in clip.takes.iter_mut() {
                if take.source_path.as_deref() == Some(new_source_path) {
                    take.source_channels = new_channels;
                    take.channel_decision = None;
                }
            }
            changed += 1;
        }

        changed
    }
}

#[cfg(test)]
mod slip_guard_tests;
