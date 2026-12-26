//! Content / render / edit fingerprints of a `TimelineState`.
//!
//! Design notes: docs/backend/hifishifter-kernel/state/model.md

use super::*;

/// **Content fingerprint** of the timeline: it changes whenever something the GUI shows
/// changes, and answers only "could the user tell this timeline from the last one?" (else no
/// notification: the frontend already holds the latest). It covers ids, geometry, track
/// structure, take lists, param arrays, scale and tempo; deliberately NOT `selected_*` and
/// `playhead_sec` (pure interaction state with their own channels). FNV-1a is used for
/// speed and sensitivity to tiny differences. A render-fingerprint variant excludes the key
/// presence bits so None<->Some key jitter causes no identical re-render. Rationale in docs.
pub fn timeline_render_fingerprint(timeline: &TimelineState) -> u64 {
    timeline_fingerprint_impl(timeline, false, false)
}

pub fn timeline_fingerprint(timeline: &TimelineState) -> u64 {
    timeline_fingerprint_impl(timeline, true, false)
}

/// User-authored timeline content, independent of asynchronous baseline analysis.
pub fn timeline_edit_fingerprint(timeline: &TimelineState) -> u64 {
    timeline_fingerprint_impl(timeline, false, true)
}
fn timeline_fingerprint_impl(
    timeline: &TimelineState,
    key_presence: bool,
    edits_only: bool,
) -> u64 {
    struct Hasher(u64);
    impl Hasher {
        fn bytes(&mut self, bytes: &[u8]) {
            for byte in bytes {
                self.0 ^= u64::from(*byte);
                self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
        fn u64(&mut self, value: u64) {
            self.bytes(&value.to_le_bytes());
        }
        fn f64(&mut self, value: f64) {
            // Fold all non-finite values into one sentinel (to the user they mean "no value");
            // NaN has dozens of bit patterns and bitwise comparison would make the fingerprint
            // jitter without any change.
            self.u64(if value.is_finite() {
                value.to_bits()
            } else {
                u64::MAX
            });
        }
        fn flag(&mut self, value: bool) {
            self.u64(u64::from(value));
        }
        fn text(&mut self, value: &str) {
            self.u64(value.len() as u64);
            self.bytes(value.as_bytes());
        }
        fn maybe(&mut self, value: Option<&str>) {
            self.text(value.unwrap_or(""));
        }
        fn curve(&mut self, values: &[f32]) {
            self.u64(values.len() as u64);
            for value in values {
                self.u64(u64::from(value.to_bits()));
            }
        }
    }
    let mut h = Hasher(0xcbf2_9ce4_8422_2325);
    h.u64(timeline.tracks.len() as u64);
    for track in &timeline.tracks {
        h.text(&track.id);
        h.text(&track.name);
        h.u64(track.order as u64);
        h.maybe(track.parent_id.as_deref());
        h.flag(track.muted);
        h.flag(track.solo);
        h.f64(f64::from(track.volume));
        h.flag(track.compose_enabled);
        h.text(track.pitch_analysis_algo.id());
        h.text(&track.color);
    }
    h.u64(timeline.clips.len() as u64);
    for clip in &timeline.clips {
        h.text(&clip.id);
        h.text(&clip.track_id);
        h.text(&clip.name);
        h.f64(clip.start_sec);
        h.f64(clip.length_sec);
        h.f64(clip.source_start_sec);
        h.f64(clip.source_end_sec);
        h.f64(f64::from(clip.playback_rate));
        h.f64(f64::from(clip.clip_playback_rate));
        h.flag(clip.reversed);
        h.flag(clip.loop_enabled);
        h.flag(clip.muted);
        h.f64(clip.loop_period_sec.unwrap_or(f64::NAN));
        h.u64(clip.channel_mode as u64);
        h.f64(f64::from(clip.gain));
        h.f64(f64::from(clip.clip_gain));
        h.f64(clip.fade_in_sec);
        h.f64(clip.fade_out_sec);
        h.f64(clip.fade_in_shape);
        h.f64(clip.fade_out_shape);
        h.f64(clip.fade_in_dir);
        h.f64(clip.fade_out_dir);
        h.f64(clip.fade_in_s);
        h.f64(clip.fade_out_s);
        h.f64(clip.snap_offset_sec);
        h.maybe(clip.group_id.as_deref());
        h.maybe(clip.source_path.as_deref());
        h.maybe(clip.active_take_id.as_deref());
        h.maybe(clip.midi_content_kind().map(|kind| match kind {
            MidiContentKind::MidiTake => "midi_take",
            MidiContentKind::PitchReference => "pitch_reference",
        }));
        h.flag(clip.has_pitch_source());
        h.u64(clip.midi_display_notes().map_or(0, |notes| notes.len()) as u64);
        h.f64(clip.midi_content_length_sec().unwrap_or(f64::NAN));
        h.flag(
            clip.midi_take
                .as_ref()
                .is_some_and(|data| data.preview.enabled),
        );
        h.u64(clip.takes.len() as u64);
        for take in &clip.takes {
            h.text(&take.id);
            h.text(&take.name);
            h.maybe(take.source_path.as_deref());
            h.f64(take.source_start_sec);
            h.f64(take.source_end_sec);
            h.f64(f64::from(take.playback_rate));
            h.flag(take.reversed);
            h.flag(take.loop_enabled);
            h.u64(take.channel_mode as u64);
            // A MIDI take's content and state all enter the fingerprint: `content_hash` covers
            // notes / expression / length / source BPM / tick / maps, and state outside the
            // hash (source rules, provenance, name, preview, pitch-bend range) is hashed
            // separately. Hashing only "has MIDI / note count" would give velocity / pitch /
            // channel / source-rule edits no new revision (MCP `committed` would read false).
            if let Some(data) = take.midi_take.as_ref() {
                h.text(&data.content_hash);
                h.text(&serde_json::to_string(&data.pitch_source).unwrap_or_default());
                h.text(&serde_json::to_string(&data.pitch_target).unwrap_or_default());
                h.text(&data.name);
                h.text(&data.source_path);
                h.u64(data.pitch_bend_ranges.len() as u64);
                for value in data.pitch_bend_ranges {
                    h.u64(u64::from(value.to_bits()));
                }
                h.text(&serde_json::to_string(&data.preview).unwrap_or_default());
            } else if let Some(notes) = take.midi_note_data.as_ref() {
                // Legacy compatibility mirror (boundary state not yet migrated to MidiTakeData).
                h.text(&serde_json::to_string(notes).unwrap_or_default());
                h.flag(take.midi_fill_gaps);
            }
        }
    }
    // Selection must enter the fingerprint: the plugin has no separate selection channel, so
    // `plugin_host_changed` is the only signal when the host changes it. `playhead_sec` stays
    // out: `get_playback_state` delivers it and it changes every frame.
    if !edits_only {
        h.maybe(timeline.selected_track_id.as_deref());
        h.maybe(timeline.selected_clip_id.as_deref());
    }
    h.f64(timeline.bpm);
    h.f64(timeline.bar_offset_sec);
    h.f64(timeline.pickup_beats);
    h.f64(timeline.project_sec);
    h.u64(timeline.project_scale_notes.len() as u64);
    h.bytes(&timeline.project_scale_notes);
    h.u64(timeline.tempo_map.as_ref().map_or(0, Vec::len) as u64);
    for point in timeline.tempo_map.iter().flatten() {
        h.text(&point.id);
        h.f64(point.position_sec);
        h.f64(point.bpm);
        h.u64(u64::from(point.numerator.unwrap_or(0)));
        h.u64(u64::from(point.denominator.unwrap_or(0)));
        h.u64(u64::from(point.scale.is_some()));
        if let Some(scale) = &point.scale {
            h.maybe(scale.key.as_deref());
            h.maybe(scale.name.as_deref());
            h.u64(scale.notes.as_ref().map_or(0, Vec::len) as u64);
            for note in scale.notes.iter().flatten() {
                h.u64(u64::from(*note));
            }
        }
    }
    let mut disabled_groups: Vec<&String> = timeline.disabled_group_ids.iter().collect();
    disabled_groups.sort();
    h.u64(disabled_groups.len() as u64);
    for id in disabled_groups {
        h.text(id);
    }
    if !edits_only {
        h.u64(timeline.params_by_root_track.len() as u64);
    }
    for (root, params) in &timeline.params_by_root_track {
        let active_pitch = params
            .pitch_edit
            .iter()
            .rposition(|v| *v != 0.)
            .map_or(0, |i| i + 1);
        let active_tension = params
            .tension_edit
            .iter()
            .rposition(|v| *v != 0.)
            .map_or(0, |i| i + 1);
        if edits_only {
            if active_pitch == 0
                && active_tension == 0
                && params.extra_params.is_empty()
                && params.extra_curves.is_empty()
                && params.param_block_edits.is_empty()
                && params.extra_params_removed.is_empty()
            {
                continue;
            }
            h.text(root);
            // frame_period_ms affects how every user curve maps to seconds.
            h.f64(params.frame_period_ms);
            h.curve(&params.pitch_edit[..active_pitch]);
            h.curve(&params.tension_edit[..active_tension]);
            let sorted: std::collections::BTreeMap<_, _> = params.extra_params.iter().collect();
            for (key, value) in sorted {
                h.text(key);
                h.f64(*value);
            }
            let mut removed: Vec<&String> = params.extra_params_removed.iter().collect();
            removed.sort();
            h.u64(removed.len() as u64);
            for key in removed {
                h.text(key);
            }
            // The edit-set `revision` is a monotonic concurrency token that a
            // history jump deliberately advances (see `set_history_position_guarded`);
            // only the block content is user-authored state worth fingerprinting.
            let block_edits = serde_json::to_value(&params.param_block_edits)
                .map(|mut value| {
                    if let Some(map) = value.as_object_mut() {
                        map.remove("revision");
                    }
                    value
                })
                .unwrap_or(serde_json::Value::Null);
            h.text(&serde_json::to_string(&block_edits).unwrap_or_default());
        } else {
            h.text(root);
            h.f64(params.frame_period_ms);
            h.flag(params.pitch_edit_user_modified);
            h.curve(&params.pitch_edit);
            // The original line must enter the fingerprint: `pitch_orig` / `dyn_orig` are what
            // the user sees in the parameter editor, and `plugin_host_changed` is the only
            // generic "analysis done, refetch" signal. Hashing only `pitch_edit` left the
            // frontend blank after capture until the user drew a stroke.
            h.curve(&params.pitch_orig);
            h.curve(&params.dyn_orig);
            // Key presence enters only the GUI fingerprint (line opacity follows it, see
            // `timeline_render_fingerprint`); render inputs contain no key, so the render
            // fingerprint skips it.
            if key_presence {
                h.flag(params.pitch_orig_key.is_some());
                h.flag(params.dyn_orig_key.is_some());
            }
        }
        if !edits_only {
            h.curve(&params.tension_edit);
        }
        let mut keys: Vec<&String> = params.extra_curves.keys().collect();
        keys.sort();
        h.u64(keys.len() as u64);
        for key in keys {
            h.text(key);
            h.curve(&params.extra_curves[key]);
        }
    }
    h.0
}
