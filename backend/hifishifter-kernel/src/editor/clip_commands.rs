//! `TimelineState` clip commands that take their policy from the process settings.
//!
//! `state` never reads config; these adapters pass `config::clip_policy()` for the callers
//! that run under the user's settings (the standalone app).

use crate::midi_take::PitchSourceOptions;
use crate::state::{
    BakePitchSourceOutcome, BakePitchSourceRequest, BulkClipStatePatch, ClipStatePatch,
    CreateClipsBulkPayload, MidiTakeInit, TimelineState,
};

pub trait ConfiguredClipCommands {
    fn add_clip_configured(
        &mut self,
        track_id: Option<String>,
        name: Option<String>,
        start_sec: Option<f64>,
        length_sec: Option<f64>,
        source_path: Option<String>,
    ) -> String;
    fn patch_clip_state_configured(&mut self, clip_id: &str, patch: ClipStatePatch);
    fn patch_clips_state_configured(&mut self, updates: &[BulkClipStatePatch]);
    fn create_clips_bulk_configured(&mut self, payload: &CreateClipsBulkPayload) -> Vec<String>;
    fn import_audio_item_configured(
        &mut self,
        audio_path: &str,
        track_id: Option<String>,
        start_sec: Option<f64>,
        channel_decision: crate::channel_policy::ChannelResolution,
        display_name: Option<&str>,
    ) -> String;
    fn create_midi_clip_configured(
        &mut self,
        track_id: Option<String>,
        start_sec: f64,
        length_sec: f64,
        name: String,
        pitch_source: Option<PitchSourceOptions>,
        init: Option<MidiTakeInit>,
    ) -> Result<String, String>;
    fn bake_midi_pitch_source_configured(
        &mut self,
        request: &BakePitchSourceRequest,
        fallback_name: &str,
    ) -> Result<BakePitchSourceOutcome, String>;
}

impl ConfiguredClipCommands for TimelineState {
    fn add_clip_configured(
        &mut self,
        track_id: Option<String>,
        name: Option<String>,
        start_sec: Option<f64>,
        length_sec: Option<f64>,
        source_path: Option<String>,
    ) -> String {
        let policy = crate::config::clip_policy();
        self.add_clip(track_id, name, start_sec, length_sec, source_path, policy)
    }

    fn patch_clip_state_configured(&mut self, clip_id: &str, patch: ClipStatePatch) {
        self.patch_clip_state(clip_id, patch, crate::config::clip_policy());
    }

    fn patch_clips_state_configured(&mut self, updates: &[BulkClipStatePatch]) {
        self.patch_clips_state(updates, crate::config::clip_policy());
    }

    fn create_clips_bulk_configured(&mut self, payload: &CreateClipsBulkPayload) -> Vec<String> {
        self.create_clips_bulk(payload, crate::config::clip_policy())
    }

    fn import_audio_item_configured(
        &mut self,
        audio_path: &str,
        track_id: Option<String>,
        start_sec: Option<f64>,
        channel_decision: crate::channel_policy::ChannelResolution,
        display_name: Option<&str>,
    ) -> String {
        let policy = crate::config::clip_policy();
        self.import_audio_item(
            audio_path,
            track_id,
            start_sec,
            channel_decision,
            display_name,
            policy,
        )
    }

    fn create_midi_clip_configured(
        &mut self,
        track_id: Option<String>,
        start_sec: f64,
        length_sec: f64,
        name: String,
        pitch_source: Option<PitchSourceOptions>,
        init: Option<MidiTakeInit>,
    ) -> Result<String, String> {
        let policy = crate::config::clip_policy();
        self.create_midi_clip(
            track_id,
            start_sec,
            length_sec,
            name,
            pitch_source,
            init,
            policy,
        )
    }

    fn bake_midi_pitch_source_configured(
        &mut self,
        request: &BakePitchSourceRequest,
        fallback_name: &str,
    ) -> Result<BakePitchSourceOutcome, String> {
        self.bake_midi_pitch_source(request, fallback_name, crate::config::clip_policy())
    }
}
