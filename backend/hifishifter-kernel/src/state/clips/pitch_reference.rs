//! Pitch-reference conversion and MIDI note remapping.
//!
//! Design notes: docs/backend/hifishifter-kernel/state/clips.md

use crate::midi_import::MidiNoteEvent;
use crate::models::PitchRange;
use crate::state::model::*;
use std::collections::HashMap;

impl TimelineState {
    /// Frame period of the pitch curves [`Self::convert_clips_to_pitch_reference`] expects.
    pub fn pitch_reference_frame_period_ms() -> f64 {
        default_frame_period_ms()
    }

    /// The clips of `clip_ids` that [`Self::convert_clips_to_pitch_reference`] would convert
    /// given a curve: audio blocks (not yet pitch references) under a root track.
    pub fn pitch_reference_conversion_candidates(&self, clip_ids: &[String]) -> Vec<&Clip> {
        clip_ids
            .iter()
            .filter_map(|clip_id| self.clips.iter().find(|c| c.id == *clip_id))
            .filter(|clip| {
                !clip.has_pitch_source() && self.resolve_root_track_id(&clip.track_id).is_some()
            })
            .collect()
    }

    /// Converts regular audio blocks to pitch-reference blocks: original pitch data becomes
    /// `midi_note_data` and `source_path` is cleared.
    ///
    /// `pitch_curves` maps clip id to its analysed pitch curve (MIDI per frame, at
    /// [`Self::pitch_reference_frame_period_ms`]); clips without a non-empty curve are skipped.
    /// Callers compute them for [`Self::pitch_reference_conversion_candidates`].
    pub fn convert_clips_to_pitch_reference(
        &mut self,
        clip_ids: &[String],
        pitch_curves: &HashMap<String, Vec<f32>>,
    ) {
        let fp_sec = Self::pitch_reference_frame_period_ms() / 1000.0;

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

            let pitch_midi: &[f32] = match pitch_curves.get(clip_id) {
                Some(curve) if !curve.is_empty() => curve,
                _ => continue,
            };

            // Convert the pitch curve to midiNoteData (merging adjacent equal notes).
            //
            // The curve is in the **timeline domain** while notes must be stored in the **source
            // domain** (invariant PN), so write back with the same mapping as
            // `update_pitch_reference_from_track_params`; otherwise clips with rate / reverse /
            // loop get a pitch line in the wrong domain and misalign at window intersection.
            let midi_notes = Self::pitch_curve_to_midi_notes(pitch_midi, fp_sec, clip.length_sec);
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
    pub(in crate::state) fn build_fallback_pitch_from_midi(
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
}
