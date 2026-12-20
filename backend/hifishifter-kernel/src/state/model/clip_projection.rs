//! Accessors for the `Clip` fields that project the active take (K6).
//!
//! Design notes: docs/backend/hifishifter-kernel/state/model.md
//!
//! The fields are `pub(crate)`: other crates read them through the getters below and write
//! them through the setters, so the compiler lists every writer outside the kernel.

use super::*;
use crate::midi_import::MidiNoteEvent;
use crate::midi_take::MidiTakeData;
use crate::models::PitchRange;

/// The same values serde fills for a missing field: outside the kernel a clip is built from
/// this and then filled through the public fields and the setters (struct literals cannot name
/// the private projection fields).
impl Default for Clip {
    fn default() -> Self {
        Self {
            id: String::new(),
            group_id: None,
            track_id: String::new(),
            name: String::new(),
            start_sec: 0.0,
            length_sec: 0.0,
            color: default_clip_color(),
            takes: Vec::new(),
            active_take_id: None,
            clip_playback_rate: default_playback_rate(),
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
            gain: default_gain(),
            clip_gain: default_gain(),
            muted: false,
            source_start_sec: 0.0,
            source_end_sec: 0.0,
            playback_rate: default_playback_rate(),
            reversed: false,
            channel_mode: 0,
            source_channels: None,
            loop_enabled: false,
            snap_offset_sec: 0.0,
            fade_in_sec: 0.0,
            fade_out_sec: 0.0,
            fade_in_curve: default_fade_curve(),
            fade_out_curve: default_fade_curve(),
            fade_in_shape: 0.0,
            fade_out_shape: 0.0,
            fade_in_dir: 0.0,
            fade_out_dir: 0.0,
            fade_in_s: 0.0,
            fade_out_s: 0.0,
            auto_fade_in_sec: 0.0,
            auto_fade_out_sec: 0.0,
            extra_curves: None,
            extra_params: None,
            formant_morph: None,
            midi_note_data: None,
            midi_fill_gaps: false,
            midi_take: None,
            loop_period_sec: None,
        }
    }
}

/// Getters: `Copy` fields return the value, the others a reference.
impl Clip {
    pub fn source_path(&self) -> &Option<String> {
        &self.source_path
    }
    pub fn source_path_relative(&self) -> &Option<String> {
        &self.source_path_relative
    }
    pub fn duration_sec(&self) -> Option<f64> {
        self.duration_sec
    }
    pub fn duration_frames(&self) -> Option<u64> {
        self.duration_frames
    }
    pub fn source_sample_rate(&self) -> Option<u32> {
        self.source_sample_rate
    }
    pub fn source_file_mtime(&self) -> Option<u64> {
        self.source_file_mtime
    }
    pub fn source_file_size(&self) -> Option<u64> {
        self.source_file_size
    }
    pub fn source_file_fingerprint(&self) -> Option<u64> {
        self.source_file_fingerprint
    }
    pub fn content_id(&self) -> &Option<String> {
        &self.content_id
    }
    pub fn content_identity(&self) -> &Option<ClipContentIdentity> {
        &self.content_identity
    }
    pub fn waveform_preview(&self) -> &Option<Vec<f32>> {
        &self.waveform_preview
    }
    pub fn pitch_range(&self) -> &Option<PitchRange> {
        &self.pitch_range
    }
    /// Take-level gain of the active take (see [`Clip::audible_gain`] for the audible value).
    pub fn gain(&self) -> f32 {
        self.gain
    }
    pub fn source_start_sec(&self) -> f64 {
        self.source_start_sec
    }
    pub fn source_end_sec(&self) -> f64 {
        self.source_end_sec
    }
    pub fn playback_rate(&self) -> f32 {
        self.playback_rate
    }
    pub fn reversed(&self) -> bool {
        self.reversed
    }
    pub fn channel_mode(&self) -> i32 {
        self.channel_mode
    }
    pub fn source_channels(&self) -> Option<u16> {
        self.source_channels
    }
    pub fn loop_enabled(&self) -> bool {
        self.loop_enabled
    }
    pub fn midi_note_data(&self) -> &Option<Vec<MidiNoteEvent>> {
        &self.midi_note_data
    }
    pub fn midi_fill_gaps(&self) -> bool {
        self.midi_fill_gaps
    }
    pub fn midi_take(&self) -> &Option<MidiTakeData> {
        &self.midi_take
    }
}

/// Setters write the projection only. Call `sync_take_from_flat()` after a batch of writes,
/// as before; `set_content_identity` and `set_midi_take` (in `clip.rs`) also write the take.
impl Clip {
    pub fn set_source_path(&mut self, value: Option<String>) {
        self.source_path = value;
    }
    pub fn set_source_path_relative(&mut self, value: Option<String>) {
        self.source_path_relative = value;
    }
    pub fn set_duration_sec(&mut self, value: Option<f64>) {
        self.duration_sec = value;
    }
    pub fn set_duration_frames(&mut self, value: Option<u64>) {
        self.duration_frames = value;
    }
    pub fn set_source_sample_rate(&mut self, value: Option<u32>) {
        self.source_sample_rate = value;
    }
    pub fn set_source_file_mtime(&mut self, value: Option<u64>) {
        self.source_file_mtime = value;
    }
    pub fn set_source_file_size(&mut self, value: Option<u64>) {
        self.source_file_size = value;
    }
    pub fn set_source_file_fingerprint(&mut self, value: Option<u64>) {
        self.source_file_fingerprint = value;
    }
    pub fn set_content_id(&mut self, value: Option<String>) {
        self.content_id = value;
    }
    pub fn set_waveform_preview(&mut self, value: Option<Vec<f32>>) {
        self.waveform_preview = value;
    }
    pub fn set_pitch_range(&mut self, value: Option<PitchRange>) {
        self.pitch_range = value;
    }
    pub fn set_gain(&mut self, value: f32) {
        self.gain = value;
    }
    pub fn set_source_start_sec(&mut self, value: f64) {
        self.source_start_sec = value;
    }
    pub fn set_source_end_sec(&mut self, value: f64) {
        self.source_end_sec = value;
    }
    pub fn set_playback_rate(&mut self, value: f32) {
        self.playback_rate = value;
    }
    pub fn set_reversed(&mut self, value: bool) {
        self.reversed = value;
    }
    pub fn set_channel_mode(&mut self, value: i32) {
        self.channel_mode = value;
    }
    pub fn set_source_channels(&mut self, value: Option<u16>) {
        self.source_channels = value;
    }
    pub fn set_loop_enabled(&mut self, value: bool) {
        self.loop_enabled = value;
    }
    pub fn set_midi_note_data(&mut self, value: Option<Vec<MidiNoteEvent>>) {
        self.midi_note_data = value;
    }
    pub fn set_midi_fill_gaps(&mut self, value: bool) {
        self.midi_fill_gaps = value;
    }
    /// Projection-only write of the content identity; `set_content_identity` also writes the
    /// active take.
    pub fn set_projected_content_identity(&mut self, value: Option<ClipContentIdentity>) {
        self.content_identity = value;
    }
    /// Projection-only write of the MIDI take; `set_midi_take` also writes the active take.
    pub fn set_projected_midi_take(&mut self, value: Option<MidiTakeData>) {
        self.midi_take = value;
    }
    /// In-place edit of the projected MIDI take (projection only, like the setters).
    pub fn midi_take_mut(&mut self) -> Option<&mut MidiTakeData> {
        self.midi_take.as_mut()
    }
}

#[cfg(test)]
mod tests;
