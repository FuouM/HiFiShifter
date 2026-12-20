//! `TimelineState` payload projection layer: `to_payload` / `to_payload_lite` and recovery
//! of derived fields.
//!
//! Design notes: docs/backend/hifishifter-kernel/state/payload.md

use super::model::*;
use crate::models::{TimelineClip, TimelineStatePayload};

impl TimelineState {
    /// The **full** payload projection of one clip, shared by full and scoped payloads.
    pub(crate) fn clip_payload(&self, c: &Clip) -> TimelineClip {
        TimelineClip {
            id: c.id.clone(),
            group_id: c.group_id.clone(),
            track_id: c.track_id.clone(),
            name: c.name.clone(),
            start_sec: c.start_sec,
            length_sec: c.length_sec,
            color: c.color.clone(),
            takes: c
                .takes
                .iter()
                .map(crate::models::TimelineClipTake::from)
                .collect(),
            active_take_id: c.active_take_id.clone(),
            source_path: c.source_path.clone(),
            source_path_relative: c.source_path_relative.clone(),
            duration_sec: c.duration_sec,
            duration_frames: c.duration_frames,
            source_sample_rate: c.source_sample_rate,
            waveform_preview: c.waveform_preview.clone(),
            pitch_range: c.pitch_range.clone(),
            gain: Some(c.gain),
            clip_gain: Some(c.clip_gain),
            muted: Some(c.muted),
            source_start_sec: Some(c.source_start_sec),
            source_end_sec: Some(c.source_end_sec),
            playback_rate: Some(c.playback_rate),
            clip_playback_rate: Some(c.clip_playback_rate),
            reversed: Some(c.reversed),
            channel_mode: Some(c.channel_mode),
            source_channels: c.source_channels,
            loop_enabled: c.loop_enabled,
            snap_offset_sec: Some(c.snap_offset_sec),
            fade_in_sec: Some(c.fade_in_sec),
            fade_out_sec: Some(c.fade_out_sec),
            fade_in_shape: Some(c.fade_in_shape),
            fade_out_shape: Some(c.fade_out_shape),
            fade_in_dir: Some(c.fade_in_dir),
            fade_out_dir: Some(c.fade_out_dir),
            auto_fade_in_sec: Some(c.auto_fade_in_sec),
            auto_fade_out_sec: Some(c.auto_fade_out_sec),
            formant_morph: c
                .formant_morph
                .as_ref()
                .map(crate::models::ClipFormantMorphPayload::from),
            midi_note_count: c.midi_note_data.as_ref().map(|n| n.len()),
            midi_note_data: c.midi_note_data.clone(),
            midi_content_kind: c.midi_content_kind().map(|kind| match kind {
                crate::state::MidiContentKind::MidiTake => "midi_take".to_string(),
                crate::state::MidiContentKind::PitchReference => "pitch_reference".to_string(),
            }),
            midi_pitch_source: c.midi_take.as_ref().map(|data| data.pitch_source),
            // The source clip name travels with the reference so the banner needs no clip lookup.
            midi_pitch_reference: c
                .midi_take
                .as_ref()
                .and_then(|data| data.pitch_reference())
                .and_then(|target| {
                    let name = target
                        .clip_id()
                        .and_then(|id| self.clips.iter().find(|clip| clip.id == id))
                        .map(|clip| clip.name.clone());
                    crate::models::MidiPitchReferencePayload::from_target(target, name)
                }),
            midi_take_note_count: c.midi_take.as_ref().map(|data| data.notes.len()),
            midi_take_length_sec: c.midi_take.as_ref().map(|data| data.effective_length_sec()),
            midi_take_note_data: c.midi_take.as_ref().map(|data| data.notes.clone()),
            midi_preview_enabled: c.midi_take.as_ref().map(|data| data.preview.enabled),
            midi_preview_gain_db: c.midi_take.as_ref().map(|data| data.preview.gain_db),
            // An empty hash means "not computed yet" (see docs), not `Some("")`.
            midi_take_content_hash: c
                .midi_take
                .as_ref()
                .map(|data| data.content_hash.clone())
                .filter(|hash| !hash.is_empty()),
            midi_source_path: c
                .midi_take
                .as_ref()
                .map(|data| data.source_path.clone())
                .filter(|path| !path.is_empty()),

            midi_fill_gaps: if c.midi_note_data.is_some() {
                Some(c.midi_fill_gaps)
            } else {
                None
            },
        }
    }
    pub fn to_payload(&self) -> TimelineStatePayload {
        let tracks_payload = build_track_payload(&self.tracks);
        let clips_payload = self
            .clips
            .iter()
            .map(|c| self.clip_payload(c))
            .collect::<Vec<_>>();

        TimelineStatePayload {
            ok: true,
            tracks: tracks_payload,
            clips: clips_payload,
            created_clip_ids: None,
            created_track_ids: None,
            selected_track_id: self.selected_track_id.clone(),
            selected_clip_id: self.selected_clip_id.clone(),
            bpm: self.bpm,
            playhead_sec: self.playhead_sec,
            project_sec: Some(self.project_sec),
            project: None,
            missing_files: None,
            tempo_map: self.tempo_map_payload(),
            disabled_group_ids: {
                let mut ids: Vec<String> = self.disabled_group_ids.iter().cloned().collect();
                ids.sort();
                ids
            },
            // History depths are filled by the command layer (see `AppState::history_depths`);
            // `TimelineState` holds no history, so the generic payload keeps `None`.
            undo_depth: None,
            redo_depth: None,
            notes_markdown: None,
            param_selection_restore: None,
            // Revisions are filled by the command layer (`AppState::timeline_payload`);
            // the kernel does not know them, so `None` (serde omits the field).
            revision: None,
            params_revision: None,
            scope_clip_ids: None,
        }
    }

    /// **Scoped payload**: `clips` describes only the clips in `clip_ids`; other entries on
    /// the frontend keep their values. `tracks` stays complete.
    pub fn to_payload_scoped(&self, clip_ids: &[String]) -> TimelineStatePayload {
        let mut payload = self.to_payload();
        let wanted: std::collections::HashSet<&str> =
            clip_ids.iter().map(|id| id.as_str()).collect();
        payload.clips = self
            .clips
            .iter()
            .filter(|c| wanted.contains(c.id.as_str()))
            .map(|c| self.clip_payload(c))
            .collect();
        payload.scope_clip_ids = Some(clip_ids.to_vec());
        payload
    }
    /// Lightweight version of `to_payload()` for regular frontend polls.
    ///
    /// Skips expensive per-clip fields (waveform_preview, pitch_range, midi_note_data)
    /// that the frontend caches separately. Reduces clone+serialize cost for
    /// projects with many clips.
    pub fn to_payload_lite(&self) -> TimelineStatePayload {
        let tracks_payload = build_track_payload(&self.tracks);
        let clips_payload = self
            .clips
            .iter()
            .map(|c| TimelineClip {
                id: c.id.clone(),
                group_id: c.group_id.clone(),
                track_id: c.track_id.clone(),
                name: c.name.clone(),
                start_sec: c.start_sec,
                length_sec: c.length_sec,
                color: c.color.clone(),
                // Lite polling also strips take-level midi_note_data (the top level is
                // already stripped; a full note array per take would bloat the payload).
                takes: c
                    .takes
                    .iter()
                    .map(|t| crate::models::TimelineClipTake::from_take(t, false))
                    .collect(),
                active_take_id: c.active_take_id.clone(),
                source_path: c.source_path.clone(),
                source_path_relative: c.source_path_relative.clone(),
                duration_sec: c.duration_sec,
                duration_frames: c.duration_frames,
                source_sample_rate: c.source_sample_rate,
                waveform_preview: None, // skip — frontend caches separately
                pitch_range: None,      // skip — frontend caches separately
                gain: Some(c.gain),
                clip_gain: Some(c.clip_gain),
                muted: Some(c.muted),
                source_start_sec: Some(c.source_start_sec),
                source_end_sec: Some(c.source_end_sec),
                playback_rate: Some(c.playback_rate),
                clip_playback_rate: Some(c.clip_playback_rate),
                reversed: Some(c.reversed),
                channel_mode: Some(c.channel_mode),
                source_channels: c.source_channels,
                loop_enabled: c.loop_enabled,
                snap_offset_sec: Some(c.snap_offset_sec),
                fade_in_sec: Some(c.fade_in_sec),
                fade_out_sec: Some(c.fade_out_sec),
                fade_in_shape: Some(c.fade_in_shape),
                fade_out_shape: Some(c.fade_out_shape),
                fade_in_dir: Some(c.fade_in_dir),
                fade_out_dir: Some(c.fade_out_dir),
                auto_fade_in_sec: Some(c.auto_fade_in_sec),
                auto_fade_out_sec: Some(c.auto_fade_out_sec),
                formant_morph: c
                    .formant_morph
                    .as_ref()
                    .map(crate::models::ClipFormantMorphPayload::from),
                midi_note_count: c.midi_note_data.as_ref().map(|n| n.len()),
                midi_note_data: None, // skip — frontend caches separately
                midi_content_kind: c.midi_content_kind().map(|kind| match kind {
                    crate::state::MidiContentKind::MidiTake => "midi_take".to_string(),
                    crate::state::MidiContentKind::PitchReference => "pitch_reference".to_string(),
                }),
                midi_pitch_source: c.midi_take.as_ref().map(|data| data.pitch_source),
                // The source clip name travels with the reference so the banner needs no lookup.
                midi_pitch_reference: c
                    .midi_take
                    .as_ref()
                    .and_then(|data| data.pitch_reference())
                    .and_then(|target| {
                        let name = target
                            .clip_id()
                            .and_then(|id| self.clips.iter().find(|clip| clip.id == id))
                            .map(|clip| clip.name.clone());
                        crate::models::MidiPitchReferencePayload::from_target(target, name)
                    }),
                midi_take_note_count: c.midi_take.as_ref().map(|data| data.notes.len()),
                midi_take_length_sec: c.midi_take.as_ref().map(|data| data.effective_length_sec()),
                midi_take_note_data: None, // skip — loaded on demand by content hash,
                midi_preview_enabled: c.midi_take.as_ref().map(|data| data.preview.enabled),
                midi_preview_gain_db: c.midi_take.as_ref().map(|data| data.preview.gain_db),
                // An empty hash means "not computed yet" (see docs), not `Some("")`.
                midi_take_content_hash: c
                    .midi_take
                    .as_ref()
                    .map(|data| data.content_hash.clone())
                    .filter(|hash| !hash.is_empty()),
                midi_source_path: c
                    .midi_take
                    .as_ref()
                    .map(|data| data.source_path.clone())
                    .filter(|path| !path.is_empty()),

                midi_fill_gaps: if c.midi_note_data.is_some() {
                    Some(c.midi_fill_gaps)
                } else {
                    None
                },
            })
            .collect::<Vec<_>>();

        TimelineStatePayload {
            ok: true,
            tracks: tracks_payload,
            clips: clips_payload,
            created_clip_ids: None,
            created_track_ids: None,
            selected_track_id: self.selected_track_id.clone(),
            selected_clip_id: self.selected_clip_id.clone(),
            bpm: self.bpm,
            playhead_sec: self.playhead_sec,
            project_sec: Some(self.project_sec),
            project: None,
            missing_files: None,
            tempo_map: self.tempo_map_payload(),
            disabled_group_ids: {
                let mut ids: Vec<String> = self.disabled_group_ids.iter().cloned().collect();
                ids.sort();
                ids
            },
            // History depths are filled by the command layer (see `AppState::history_depths`);
            // `TimelineState` holds no history, so the generic payload keeps `None`.
            undo_depth: None,
            redo_depth: None,
            notes_markdown: None,
            param_selection_restore: None,
            // Revisions are filled by the command layer (`AppState::timeline_payload`);
            // the kernel does not know them, so `None` (serde omits the field).
            revision: None,
            params_revision: None,
            scope_clip_ids: None,
        }
    }

    /// Rebuilds the omitted `duration_sec` from `duration_frames` / `source_sample_rate`.
    /// Project files drop the derivable value; this restores it on load/import.
    pub fn restore_derived_clip_fields(&mut self) {
        for clip in &mut self.clips {
            if clip.duration_sec.is_some() {
                continue;
            }
            if let (Some(frames), Some(sample_rate)) =
                (clip.duration_frames, clip.source_sample_rate)
            {
                if sample_rate > 0 {
                    clip.duration_sec = Some(frames as f64 / sample_rate as f64);
                }
            }
        }
    }

    /// Reads file metadata + content fingerprint from disk for each take's `source_path` and
    /// fills `source_file_size`, `source_file_mtime`, `source_file_fingerprint`. A fingerprint
    /// persisted in the project file wins (it is the original-file hash used for matching);
    /// it is computed from disk only when absent.
    pub fn populate_clip_file_metadata(clip: &mut Clip) {
        for take in &mut clip.takes {
            let Some(ref source_path) = take.source_path else {
                continue;
            };
            let p = std::path::Path::new(source_path);
            if !p.exists() {
                continue;
            }
            if let Ok(meta) = std::fs::metadata(p) {
                take.source_file_size = Some(meta.len());
                take.source_file_mtime = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs());
            }
            if take.source_file_fingerprint.is_none() {
                if let Some(fp) = crate::audio_utils::compute_file_fingerprint(p) {
                    take.source_file_fingerprint = Some(fp);
                }
            }
            // Backfill source channels (pre-v5 takes lack it); the header probe is O(1)
            // and runs only when missing.
            if take.source_channels.is_none() {
                if let Some(info) = crate::audio_utils::try_read_audio_header_only(p) {
                    if info.channels > 0 {
                        take.source_channels = Some(info.channels);
                    }
                }
            }
        }
        let take: ClipTake = clip.active_take().clone();
        take.apply_to_clip(clip);
    }
}

#[cfg(test)]
mod scoped_payload_tests {
    use super::*;

    fn timeline_with_three_clips() -> (TimelineState, Vec<String>) {
        let mut state = TimelineState::default();
        let track = state.tracks[0].id.clone();
        let mut ids = Vec::new();
        for index in 0..3 {
            let id = state
                .create_midi_clip(
                    Some(track.clone()),
                    index as f64 * 8.0,
                    4.0,
                    format!("clip-{index}"),
                    None,
                    None,
                    Default::default(),
                )
                .unwrap();
            ids.push(id);
        }
        (state, ids)
    }

    /// **A scoped payload shrinks the clip count, not the fields.** A missing field would
    /// freeze on its old value on the most common path, so the JSON of the same clip in both
    /// payloads is compared field by field.
    #[test]
    fn scoped_payload_carries_the_same_clip_as_the_full_one() {
        let (state, ids) = timeline_with_three_clips();
        let full = state.to_payload();
        assert_eq!(full.clips.len(), 3);
        assert!(full.scope_clip_ids.is_none(), "全量载荷不得声明作用域");

        let scoped = state.to_payload_scoped(&[ids[1].clone()]);
        assert_eq!(scoped.clips.len(), 1, "只回被点名的片段");
        assert_eq!(scoped.clips[0].id, ids[1]);
        assert_eq!(scoped.scope_clip_ids, Some(vec![ids[1].clone()]));

        let full_entry = full.clips.iter().find(|c| c.id == ids[1]).unwrap();
        let full_json = serde_json::to_value(full_entry).unwrap();
        let scoped_json = serde_json::to_value(&scoped.clips[0]).unwrap();
        assert_eq!(scoped_json, full_json, "作用域条目必须与全量条目逐字段相同");
    }

    /// Unknown ids neither panic nor invent entries: `clips` is empty, scope still declared.
    #[test]
    fn scoped_payload_ignores_unknown_ids() {
        let (state, _) = timeline_with_three_clips();
        let scoped = state.to_payload_scoped(&["does-not-exist".to_string()]);
        assert!(scoped.clips.is_empty());
        assert_eq!(
            scoped.scope_clip_ids,
            Some(vec!["does-not-exist".to_string()])
        );
        // Tracks stay complete: omitting them would need a new "absent = unchanged" contract.
        assert_eq!(scoped.tracks.len(), state.tracks.len());
    }

    /// `scope_clip_ids` serializes as snake_case in JSON (the frontend reads that key).
    #[test]
    fn scope_is_serialised_as_snake_case() {
        let (state, ids) = timeline_with_three_clips();
        let scoped = state.to_payload_scoped(&ids);
        let json = serde_json::to_value(&scoped).unwrap();
        assert!(json.get("scope_clip_ids").is_some());
        let full = serde_json::to_value(state.to_payload()).unwrap();
        assert!(full.get("scope_clip_ids").is_none(), "全量载荷不得带该键");
    }
}
