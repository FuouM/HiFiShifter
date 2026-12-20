//! `TimelineState` take command layer: take / flat-projection sync, reversal, channel mode,
//! pack and explode.
//!
//! Design notes: docs/backend/hifishifter-kernel/state/takes.md

use super::model::*;
use crate::error_code::ErrorCode;
use crate::midi_take::{
    MidiPreviewPatch, MidiPreviewSettings, PitchSourceOptions, PitchSourceState, PitchSourceTarget,
};

impl TimelineState {
    /// Normalizes takes on every clip: legacy projects (empty `takes`) get one take built from
    /// the active projection; otherwise the active take is materialized into the projection.
    /// Also runs the one-time legacy fade migration (v3 / early v4 named curve strings ->
    /// REAPER shape/curvature). Every deserialization boundary passes through here.
    pub fn normalize_clip_takes(&mut self) {
        for clip in &mut self.clips {
            clip.reconcile_legacy_fade_fields();
            clip.normalize_takes();
        }
        // Repair dangling pitch references at load/undo boundaries (undo/merge can produce
        // a state where the source clip is already deleted).
        self.project_pitch_references();
    }

    /// Writes every clip's active projection back to its take (sync after runtime edits).
    pub fn sync_clip_takes_from_flat(&mut self) {
        for clip in &mut self.clips {
            clip.sync_take_from_flat();
        }
    }

    /// Attaches the source clip's MIDI content to the target clip's active take and enables
    /// the pitch reference. Writes the **target take itself** (audio + MIDI in one take, like
    /// ARA); no new clip, track or take (I707). Preview is turned off, the take is renamed
    /// to name its origin, and the target's source window is left alone.
    pub fn attach_midi_pitch_source(
        &mut self,
        target_clip_id: &str,
        source_clip_id: &str,
        source_take_id: Option<&str>,
        options: PitchSourceOptions,
    ) -> Result<super::AttachPitchSourceOutcome, String> {
        let request = super::AttachPitchSourceRequest {
            clip_id: target_clip_id.to_string(),
            source_clip_id: source_clip_id.to_string(),
            take_id: source_take_id.map(str::to_string),
            options: Some(options),
        };
        // Validate first: the command layer validates before its checkpoint too; repeating it
        // gives direct callers the same error.
        self.validate_attach_midi_pitch_source(&request)?;
        // 1. Clone the source content (validation already ruled out `not_a_midi_take`).
        let source = self
            .clips
            .iter()
            .find(|clip| clip.id == source_clip_id)
            .ok_or_else(|| format!("clip_not_found: {source_clip_id}"))?;
        let source_take = match source_take_id.filter(|id| !id.is_empty()) {
            Some(id) => source
                .takes
                .iter()
                .find(|take| take.id == id)
                .ok_or_else(|| format!("take_not_found: {id}"))?,
            None => source
                .takes
                .get(source.active_take_index())
                .ok_or_else(|| "take_not_found".to_string())?,
        };
        let mut data = source_take
            .midi_take
            .clone()
            .ok_or_else(|| "not_a_midi_take".to_string())?;
        let source_name = source.name.clone();
        // 2. A reference is not for listening: enable the source, disable preview.
        data.pitch_source = PitchSourceState::enabled_with(options);
        data.preview.enabled = false;
        // 3. The name states its origin.
        data.name = format!("参考 · {source_name}");
        // 4. Provenance: identity only; it does not affect flattening (still only `flatten_with`).
        data.pitch_target = PitchSourceTarget::Clip {
            clip_id: source_clip_id.to_string(),
            take_id: source_take_id
                .filter(|id| !id.is_empty())
                .map(str::to_string),
        };
        let note_count = data.notes.len();
        // 5. Write the target take itself.
        let clip = self
            .clips
            .iter_mut()
            .find(|clip| clip.id == target_clip_id)
            .ok_or_else(|| format!("clip_not_found: {target_clip_id}"))?;
        let index = clip.active_take_index();
        let take = clip
            .takes
            .get_mut(index)
            .ok_or_else(|| "take_not_found".to_string())?;
        take.set_midi_take(data);
        // 6. Target take -> clip projection.
        let active = clip.active_take().clone();
        active.apply_to_clip(clip);
        Ok(super::AttachPitchSourceOutcome {
            note_count,
            source_name,
        })
    }

    /// Turns dangling "taken from MIDI clip" provenance back into the take's own notes and
    /// returns how many were repaired. Only the provenance changes, never the notes.
    pub fn project_pitch_references(&mut self) -> usize {
        // Compute the still-valid provenance set as owned data first: one mutable borrow and
        // no half-edited state seen while iterating.
        let mut midi_take_ids: std::collections::HashMap<
            String,
            std::collections::HashSet<String>,
        > = std::collections::HashMap::new();
        let mut clips_with_active_midi: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        for clip in &self.clips {
            let ids: std::collections::HashSet<String> = clip
                .takes
                .iter()
                .filter(|take| take.midi_take.is_some())
                .map(|take| take.id.clone())
                .collect();
            if clip.active_take().midi_take.is_some() {
                clips_with_active_midi.insert(clip.id.clone());
            }
            midi_take_ids.insert(clip.id.clone(), ids);
        }
        let mut repaired = 0usize;
        for clip in &mut self.clips {
            let mut dirty = false;
            for take in &mut clip.takes {
                let Some(data) = take.midi_take.as_mut() else {
                    continue;
                };
                let Some(target) = data.pitch_reference() else {
                    continue;
                };
                let source_clip_id = target.clip_id().unwrap_or_default().to_string();
                let alive = match target.take_id() {
                    Some(take_id) => midi_take_ids
                        .get(&source_clip_id)
                        .is_some_and(|ids| ids.contains(take_id)),
                    None => clips_with_active_midi.contains(&source_clip_id),
                };
                if alive {
                    continue;
                }
                data.pitch_target = PitchSourceTarget::Own;
                // Provenance is not part of content_hash (a derivation rule is not content).
                dirty = true;
                repaired += 1;
            }
            if dirty {
                let active = clip.active_take().clone();
                active.apply_to_clip(clip);
            }
        }
        repaired
    }

    /// Updates a take's **pitch source** (I20). The only write entry of the standalone app;
    /// the plugin side calls it at the projection boundary after persisting
    /// `EditState.midi_pitch_sources`. Patch semantics: `enabled` flips only the switch and
    /// `options` changes only the rules; disabling keeps the rules and leaves every note
    /// untouched. `keep_indices` is expressed as muting the other notes.
    pub fn set_midi_pitch_source(
        &mut self,
        clip_id: &str,
        take_id: Option<&str>,
        update: crate::state::PitchSourceUpdate,
    ) -> Result<(), String> {
        // Validate first (the command layer also runs `validate_midi_pitch_source` before its
        // checkpoint); repeating it gives direct callers the same error.
        self.validate_midi_pitch_source(clip_id, take_id, &update)?;
        let clip = self
            .clips
            .iter_mut()
            .find(|clip| clip.id == clip_id)
            .ok_or_else(|| format!("clip_not_found: {clip_id}"))?;
        let take = match take_id.filter(|id| !id.is_empty()) {
            Some(id) => clip
                .takes
                .iter_mut()
                .find(|take| take.id == id)
                .ok_or_else(|| format!("take_not_found: {id}"))?,
            None => {
                let index = clip.active_take_index();
                clip.takes
                    .get_mut(index)
                    .ok_or_else(|| "take_not_found".to_string())?
            }
        };
        let data = take
            .midi_take
            .as_mut()
            .ok_or_else(|| "not_a_midi_take".to_string())?;
        // The CAS check must come before any write, or a hash mismatch is reported after
        // the content is half edited.
        if let Some(expected) = update
            .expected_content_hash
            .as_deref()
            .filter(|hash| !hash.is_empty())
        {
            if data.content_hash != expected {
                return Err(ErrorCode::MidiPitchSourceStale.code().into());
            }
        }
        if let Some(keep) = update.keep_indices.as_deref() {
            if keep.iter().any(|index| *index >= data.notes.len()) {
                return Err(ErrorCode::MidiPitchSourceInvalidIndex.code().into());
            }
            let wanted: std::collections::HashSet<usize> = keep.iter().copied().collect();
            for (index, note) in data.notes.iter_mut().enumerate() {
                note.muted = !wanted.contains(&index);
            }
        }
        // Patch semantics: only the supplied fields change; the switch is not the rules.
        if let Some(enabled) = update.enabled {
            data.pitch_source.enabled = enabled;
        }
        if let Some(options) = update.options {
            data.pitch_source.options = options;
        }
        // Muting changes content (it is part of content_hash), so the hash must be recomputed.
        data.refresh_hash();
        // The legacy mirror must follow the source: the old timeline read path still draws
        // curves from it.
        take.sync_legacy_midi_mirror();
        let active = clip.active_take().clone();
        active.apply_to_clip(clip);
        Ok(())
    }

    /// Patches MIDI preview settings (only supplied fields change). Monitoring only; not part
    /// of `pitch_orig`.
    pub fn set_midi_preview_patch(
        &mut self,
        clip_id: &str,
        take_id: Option<&str>,
        patch: MidiPreviewPatch,
    ) -> Result<(), String> {
        let clip = self
            .clips
            .iter_mut()
            .find(|clip| clip.id == clip_id)
            .ok_or_else(|| format!("clip_not_found: {clip_id}"))?;
        let take = match take_id.filter(|id| !id.is_empty()) {
            Some(id) => clip
                .takes
                .iter_mut()
                .find(|take| take.id == id)
                .ok_or_else(|| format!("take_not_found: {id}"))?,
            None => {
                let index = clip.active_take_index();
                clip.takes
                    .get_mut(index)
                    .ok_or_else(|| "take_not_found".to_string())?
            }
        };
        let data = take
            .midi_take
            .as_mut()
            .ok_or_else(|| "not_a_midi_take".to_string())?;
        patch.apply(&mut data.preview);
        let active = clip.active_take().clone();
        active.apply_to_clip(clip);
        Ok(())
    }

    /// Sets MIDI preview switch/volume. Monitoring only; not part of `pitch_orig`.
    pub fn set_midi_preview(
        &mut self,
        clip_id: &str,
        take_id: Option<&str>,
        settings: MidiPreviewSettings,
    ) -> Result<(), String> {
        let clip = self
            .clips
            .iter_mut()
            .find(|clip| clip.id == clip_id)
            .ok_or_else(|| format!("clip_not_found: {clip_id}"))?;
        let take = match take_id {
            Some(id) => clip
                .takes
                .iter_mut()
                .find(|take| take.id == id)
                .ok_or_else(|| format!("take_not_found: {id}"))?,
            None => {
                let index = clip.active_take_index();
                clip.takes
                    .get_mut(index)
                    .ok_or_else(|| "take_not_found".to_string())?
            }
        };
        let data = take
            .midi_take
            .as_mut()
            .ok_or_else(|| "not_a_midi_take".to_string())?;
        data.preview = settings;
        let active = clip.active_take().clone();
        active.apply_to_clip(clip);
        Ok(())
    }

    /// Flips one take's playback direction (forward <-> reversed).
    ///
    /// Same convention as the direction flip in [`TimelineState::patch_clip_state`]: the take's
    /// source window / loop anchor is converted from the pre-flip consumption window (span
    /// uses the take's combined rate) so the consumed content is unchanged. NOT affected by
    /// "sync edit all takes". Returns whether the take is active (the caller then reschedules
    /// analysis / formant rebuild; flipping an inactive take changes nothing audible).
    pub fn set_clip_take_reversed(
        &mut self,
        clip_id: &str,
        take_id: &str,
        reversed: bool,
    ) -> Result<bool, String> {
        let clip = self
            .clips
            .iter_mut()
            .find(|c| c.id == clip_id)
            .ok_or_else(|| format!("clip not found: {clip_id}"))?;
        let clip_len = clip.length_sec;
        let clip_rate = clip.clip_playback_rate;
        let is_active = clip.active_take_id.as_deref() == Some(take_id);
        if is_active {
            // The in-memory projection is authoritative for the active take: materialize
            // flat into the take entry first so a stale window is not read as pre-flip.
            clip.sync_take_from_flat();
        }
        let take = clip
            .takes
            .iter_mut()
            .find(|t| t.id == take_id)
            .ok_or_else(|| format!("take not found: {take_id}"))?;
        if take.reversed != reversed {
            flip_take_playback_direction(take, clip_len, clip_rate as f64);
            take.reversed = reversed;
        }
        if is_active {
            // Flipping the active take changes audible content: materialize to the projection.
            let take = take.clone();
            take.apply_to_clip(clip);
        }
        Ok(is_active)
    }

    /// Sets a take's channel mode (0..=4, matching REAPER CHANMODE). Returns whether the take
    /// is active (an active mode change alters audible content and render-cache semantics, so
    /// the caller reschedules analysis / formant rebuild).
    pub fn set_clip_take_channel_mode(
        &mut self,
        clip_id: &str,
        take_id: &str,
        channel_mode: i32,
    ) -> Result<bool, String> {
        let mode = crate::channel_mode::TakeChannelMode::from_raw(channel_mode);
        let clip = self
            .clips
            .iter_mut()
            .find(|c| c.id == clip_id)
            .ok_or_else(|| format!("clip not found: {clip_id}"))?;
        let is_active = clip.active_take_id.as_deref() == Some(take_id);
        if is_active {
            // Materialize first so the projection's stale mode is not written back over the
            // new value by `apply_to_clip` below.
            clip.sync_take_from_flat();
        }
        let take = clip
            .takes
            .iter_mut()
            .find(|t| t.id == take_id)
            .ok_or_else(|| format!("take not found: {take_id}"))?;
        take.channel_mode = mode.raw();
        // An explicit user choice stamps the "user decision" seal: auto channel scan never
        // rewrites this take. The seal must record the user's mode, or the load boundary
        // treats it as forged and clears it (see `clear_untrusted_channel_seals`).
        take.channel_decision = Some(crate::channel_decision::ChannelDecisionRecord::user(
            take.channel_mode,
        ));
        if is_active {
            let take = take.clone();
            take.apply_to_clip(clip);
        }
        Ok(is_active)
    }

    /// Packs the selected clips into one multi-take clip.
    ///
    /// - The result spans the earliest start to the latest end of the sources.
    /// - Every take of every source enters the result, with its source window converted from
    ///   the source clip's timeline position (forward / reversed / loop handled separately) so
    ///   content stays aligned.
    /// - The result lands on the first source's track and all sources are deleted.
    pub fn pack_clips_into_takes(&mut self, clip_ids: &[String]) -> Option<String> {
        let mut sources: Vec<Clip> = Vec::new();
        for id in clip_ids {
            if let Some(clip) = self.clips.iter().find(|c| c.id == *id) {
                if !sources.iter().any(|c| c.id == clip.id) {
                    sources.push(clip.clone());
                }
            }
        }
        if sources.len() < 2 {
            return None;
        }

        let track_id = sources[0].track_id.clone();
        let start = sources
            .iter()
            .map(|c| c.start_sec)
            .fold(f64::INFINITY, f64::min)
            .max(0.0);
        let end = sources
            .iter()
            .map(|c| c.start_sec + c.length_sec)
            .fold(f64::NEG_INFINITY, f64::max)
            .max(start + 0.01);
        let length = (end - start).max(0.01);

        let mut packed_takes: Vec<ClipTake> = Vec::new();
        for source in &mut sources {
            source.normalize_takes();
            // Local offset of the source in the merged span (delta >= 0). Each take must still
            // sound at its original timeline position:
            // - non-loop forward: shift window [ss,se) by delta*rate (negative start = leading
            //   silence); window length stays the source's trim length;
            // - non-loop reversed: the anchor is source_end, shifted the other way;
            // - loop: wrap happens over the whole media, so shift the anchor mod duration.
            // Unlike split, fade/muted/snap_offset/formant overrides are intentionally NOT
            // inherited: the packed container starts with default item-level properties.
            let delta = (source.start_sec - start).max(0.0);
            for take in &source.takes {
                let source_clip_rate =
                    if source.clip_playback_rate.is_finite() && source.clip_playback_rate > 1e-6 {
                        source.clip_playback_rate as f64
                    } else {
                        1.0
                    };
                let take_rate = if take.playback_rate.is_finite() && take.playback_rate > 1e-6 {
                    take.playback_rate as f64
                } else {
                    1.0
                };
                // The old clip-level rate folds into the new take; the new clip rate is 1, so
                // the timeline consumption rate is unchanged.
                let rate = source_clip_rate * take_rate;
                let mut packed = take.clone();
                packed.id = new_id("take");
                if source.takes.len() > 1 {
                    packed.name = format!("{} · {}", source.name, packed.name);
                } else if !source.name.is_empty() {
                    packed.name = source.name.clone();
                }
                packed.playback_rate = (rate as f32).clamp(0.1, 10.0);
                if take.loop_enabled {
                    match clip_take_media_duration_sec(take).filter(|d| d.is_finite() && *d > 1e-9)
                    {
                        Some(media_total) => {
                            let wrap = |value: f64| -> f64 {
                                let m = value % media_total;
                                if m < 0.0 {
                                    m + media_total
                                } else {
                                    m
                                }
                            };
                            if take.reversed {
                                packed.source_end_sec = wrap(take.source_end_sec + delta * rate);
                            } else {
                                packed.source_start_sec =
                                    wrap(take.source_start_sec - delta * rate);
                            }
                        }
                        None => {
                            // Media duration unknown: non-wrapping shift (best effort).
                            if take.reversed {
                                packed.source_end_sec = take.source_end_sec + delta * rate;
                            } else {
                                packed.source_start_sec = take.source_start_sec - delta * rate;
                            }
                        }
                    }
                } else if take.reversed {
                    packed.source_end_sec = take.source_end_sec + delta * rate;
                    packed.source_start_sec = take.source_start_sec + delta * rate;
                } else {
                    packed.source_start_sec = take.source_start_sec - delta * rate;
                    packed.source_end_sec = take.source_end_sec - delta * rate;
                }
                if let Some(notes) = packed.midi_note_data.as_mut() {
                    for note in notes {
                        note.start_sec += delta;
                        note.end_sec += delta;
                    }
                }
                // Fold the item layer into the take: on the source, take and item gain
                // multiply, but the new container has only the take layer, so the new clip's
                // item layer stays 1.0. A muted source folds its takes to 0 (silent, not
                // suddenly audible after packing).
                let mute_fold = if source.muted { 0.0 } else { 1.0 };
                packed.gain =
                    crate::gain::clamp_take_gain(packed.gain * source.item_gain() * mute_fold);
                packed_takes.push(packed);
            }
        }
        if packed_takes.is_empty() {
            return None;
        }

        let active_take_id = Some(packed_takes[0].id.clone());
        let packed_id = new_id("clip");
        let name = sources[0].name.clone();
        let color = sources[0].color.clone();
        let mut packed = Clip {
            loop_period_sec: None,
            id: packed_id.clone(),
            group_id: None,
            track_id,
            name,
            start_sec: start,
            length_sec: length,
            color,
            takes: packed_takes,
            active_take_id,
            clip_playback_rate: 1.0,
            source_path: None,
            source_path_relative: None,
            duration_sec: None,
            duration_frames: None,
            source_sample_rate: None,
            source_file_mtime: None,
            source_file_size: None,
            source_file_fingerprint: None,
            content_id: None,
            content_identity: None,
            waveform_preview: None,
            pitch_range: None,
            gain: 1.0,
            clip_gain: 1.0,
            muted: false,
            source_start_sec: 0.0,
            source_end_sec: length,
            playback_rate: 1.0,
            reversed: false,
            channel_mode: 0,
            source_channels: None,
            loop_enabled: false,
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
        packed.normalize_takes();

        let remove: std::collections::HashSet<&str> =
            sources.iter().map(|c| c.id.as_str()).collect();
        self.clips.retain(|c| !remove.contains(c.id.as_str()));
        self.ensure_project_end_sec(start + length);
        self.clips.push(packed);
        self.selected_clip_id = Some(packed_id.clone());
        self.selected_track_id = Some(
            self.clips
                .iter()
                .find(|c| c.id == packed_id)?
                .track_id
                .clone(),
        );
        Some(packed_id)
    }

    /// Explodes a multi-take clip into one clip per take, keeping the original geometry and
    /// container-level properties; returns the new clip ids.
    ///
    /// Placement expands downward: take `idx` goes to the track `idx` rows below the source in
    /// visual order (idx 0 is the source track). Missing tracks are created at the bottom by
    /// cloning the source track's settings, so each take gets its own row.
    pub fn explode_clip_takes(&mut self, clip_id: &str) -> Vec<String> {
        let Some(mut source) = self.clips.iter().find(|c| c.id == clip_id).cloned() else {
            return Vec::new();
        };
        source.normalize_takes();
        let source_track_id = source.track_id.clone();
        let source_track = self
            .tracks
            .iter()
            .find(|t| t.id == source_track_id)
            .cloned();
        let mut visual_ids = self.visual_track_ids();
        let source_row = visual_ids
            .iter()
            .position(|id| *id == source_track_id)
            .unwrap_or(0);

        let mut created = Vec::new();
        for (idx, take) in source.takes.iter().enumerate() {
            // Target row = `idx` rows below the source; create tracks as needed and
            // recompute the visual row list.
            let target_row = source_row + idx;
            while visual_ids.len() <= target_row {
                let Some(template) = source_track.as_ref() else {
                    break;
                };
                let track = Track {
                    id: new_id("track"),
                    name: template.name.clone(),
                    parent_id: template.parent_id.clone(),
                    order: self.next_track_order,
                    muted: template.muted,
                    solo: template.solo,
                    volume: template.volume,
                    compose_enabled: template.compose_enabled,
                    pitch_analysis_algo: template.pitch_analysis_algo.clone(),
                    color: template.color.clone(),
                };
                self.next_track_order += 1;
                self.tracks.push(track);
                // Keep "Vec order == display order" (visual_track_ids uses Vec order).
                self.normalize_track_vec();
                visual_ids = self.visual_track_ids();
            }
            let Some(target_track_id) = visual_ids.get(target_row).cloned() else {
                continue;
            };

            let mut clip = source.clone();
            clip.id = new_id("clip");
            clip.group_id = None;
            clip.track_id = target_track_id;
            if idx > 0 {
                clip.name = if take.name.trim().is_empty() {
                    format!("{} {}", source.name, idx + 1)
                } else {
                    take.name.clone()
                };
            }
            clip.takes = vec![take.clone()];
            clip.active_take_id = Some(take.id.clone());
            clip.normalize_takes();
            let id = clip.id.clone();
            self.ensure_project_end_sec(clip.start_sec + clip.length_sec);
            self.clips.push(clip);
            created.push(id);
        }
        self.clips.retain(|c| c.id != clip_id);
        if let Some(first) = created.first() {
            self.selected_clip_id = Some(first.clone());
            if let Some(clip) = self.clips.iter().find(|c| c.id == *first) {
                self.selected_track_id = Some(clip.track_id.clone());
            }
        }
        created
    }
}
