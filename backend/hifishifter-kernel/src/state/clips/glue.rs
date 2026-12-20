//! Clip glue (merge into one clip) and pitch-clip glue.
//!
//! Design notes: docs/backend/hifishifter-kernel/state/clips.md

use crate::midi_import::MidiNoteEvent;
use crate::models::PitchRange;
use crate::state::model::*;
use crate::state::BakedGlueSource;

impl TimelineState {
    /// Glues the clips into one. `baked` is the rendered audio of the selection (from
    /// [`Self::glue_bake_plan`]); `None` means the bake failed or was not needed, and the glued
    /// clip keeps the first clip's source over the merged span.
    pub fn glue_clips(&mut self, clip_ids: &[String], baked: Option<BakedGlueSource>) {
        let Some(selected) = self.glue_selection(clip_ids) else {
            return;
        };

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

        // The baked audio holds every selected clip, not only the first clip's source payload.
        if let Some(BakedGlueSource {
            path: glue_path,
            info,
        }) = baked
        {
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
}
