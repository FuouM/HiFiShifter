// Command wrappers split out of the `commands.rs` facade; logic stays in commands/midi.rs.
use super::*;
use crate::state::AppState;
use tauri::State;

command! {
    pub fn get_midi_tracks(
        state: State<'_, AppState>,
        midi_path: String,
        clipboard_guid: Option<String>,
    ) -> serde_json::Value {
        midi::get_midi_tracks(state.inner(), midi_path, clipboard_guid)
    }
}

command! {
    pub fn read_midi_clipboard_to_memory(state: State<'_, AppState>) -> serde_json::Value {
        midi::read_midi_clipboard_to_memory(state.inner())
    }
}

command! {
    /// Import MIDI into the parameter line (pitch). `selectionRanges` are the parameter editor's
    /// multi-selection: notes align to the first range start and only frames inside any range are
    /// written (gaps keep their value).
    pub fn import_midi_to_pitch(
        state: State<'_, AppState>,
        midi_path: String,
        track_indices: Vec<usize>,
        selection_ranges: Option<Vec<param_selection_window::SelectionFrameRange>>,
        fill_gaps: Option<bool>,
        note_bpm_mode: Option<String>,
        specified_bpm: Option<f64>,
        import_midi_bpm_as_project: Option<bool>,
        clipboard_guid: Option<String>,
        close_leading_gap: Option<bool>,
    ) -> serde_json::Value {
        midi::import_midi_to_pitch(
            state.inner(),
            midi_path,
            track_indices,
            selection_ranges,
            fill_gaps,
            note_bpm_mode,
            specified_bpm,
            import_midi_bpm_as_project,
            clipboard_guid,
            close_leading_gap,
        )
    }
}

command! {
    pub fn import_midi_as_clip(
        state: State<'_, AppState>,
        midi_path: String,
        track_indices: Vec<usize>,
        track_id: Option<String>,
        start_sec: f64,
        fill_gaps: Option<bool>,
        multi_track_merge: Option<bool>,
        note_bpm_mode: Option<String>,
        specified_bpm: Option<f64>,
        import_midi_bpm_as_project: Option<bool>,
        clipboard_guid: Option<String>,
        close_leading_gap: Option<bool>,
        import_midi_as_tempo_map: Option<bool>,
        import_midi_tempo: Option<bool>,
        import_midi_time_signature: Option<bool>,
        import_midi_key_signature: Option<bool>,
    ) -> hifishifter_kernel::models::TimelineStatePayload {
        midi::import_midi_as_clip(
            state.inner(),
            midi_path,
            track_indices,
            track_id,
            start_sec,
            fill_gaps,
            multi_track_merge,
            note_bpm_mode,
            specified_bpm,
            import_midi_bpm_as_project,
            clipboard_guid,
            close_leading_gap,
            import_midi_as_tempo_map,
            import_midi_tempo,
            import_midi_time_signature,
            import_midi_key_signature,
        )
    }
}

command! {
    pub fn replace_midi_clip_data(
        state: State<'_, AppState>,
        clip_id: String,
        midi_path: String,
        track_indices: Vec<usize>,
        fill_gaps: Option<bool>,
        note_bpm_mode: Option<String>,
        specified_bpm: Option<f64>,
        import_midi_bpm_as_project: Option<bool>,
        clipboard_guid: Option<String>,
        close_leading_gap: Option<bool>,
    ) -> hifishifter_kernel::models::TimelineStatePayload {
        midi::replace_midi_clip_data(
            state.inner(),
            clip_id,
            midi_path,
            track_indices,
            fill_gaps,
            note_bpm_mode,
            specified_bpm,
            import_midi_bpm_as_project,
            clipboard_guid,
            close_leading_gap,
        )
    }
}

command! {
    pub fn import_midi_as_take(
        state: State<'_, AppState>,
        midi_path: String,
        track_indices: Vec<usize>,
        track_id: Option<String>,
        start_sec: f64,
        multi_track_merge: Option<bool>,
        note_bpm_mode: Option<String>,
        specified_bpm: Option<f64>,
        import_midi_bpm_as_project: Option<bool>,
        clipboard_guid: Option<String>,
        close_leading_gap: Option<bool>,
        midi_pitch_source: Option<bool>,
    ) -> hifishifter_kernel::models::TimelineStatePayload {
        midi::import_midi_as_take(
            state.inner(),
            midi_path,
            track_indices,
            track_id,
            start_sec,
            multi_track_merge,
            note_bpm_mode,
            specified_bpm,
            import_midi_bpm_as_project,
            clipboard_guid,
            close_leading_gap,
            midi_pitch_source,
        )
    }
}

command! {
    pub fn get_midi_take(
        state: State<'_, AppState>,
        clip_id: String,
        take_id: Option<String>,
    ) -> serde_json::Value {
        midi::get_midi_take(state.inner(), clip_id, take_id)
    }
}

command! {
    pub fn edit_midi_take(
        state: State<'_, AppState>,
        clip_id: String,
        take_id: Option<String>,
        patch: serde_json::Value,
    ) -> serde_json::Value {
        midi::edit_midi_take(state.inner(), clip_id, take_id, patch)
    }
}

command! {
    pub fn create_midi_clip(
        state: State<'_, AppState>,
        track_id: Option<String>,
        start_sec: f64,
        length_sec: f64,
        name: String,
        pitch_source: Option<bool>,
        init: Option<crate::state::MidiTakeInit>,
    ) -> serde_json::Value {
        midi::create_midi_clip(
            state.inner(),
            track_id,
            start_sec,
            length_sec,
            name,
            pitch_source,
            init,
        )
    }
}

command! {
    pub fn replace_midi_take(
        state: State<'_, AppState>,
        clip_id: String,
        midi_path: String,
        track_indices: Vec<usize>,
        note_bpm_mode: Option<String>,
        specified_bpm: Option<f64>,
        import_midi_bpm_as_project: Option<bool>,
        clipboard_guid: Option<String>,
        close_leading_gap: Option<bool>,
        multi_track_merge: Option<bool>,
    ) -> hifishifter_kernel::models::TimelineStatePayload {
        midi::replace_midi_take(
            state.inner(),
            clip_id,
            midi_path,
            track_indices,
            note_bpm_mode,
            specified_bpm,
            import_midi_bpm_as_project,
            clipboard_guid,
            close_leading_gap,
            multi_track_merge,
        )
    }
}

command! {
    pub fn split_midi_clip_tracks(
        state: State<'_, AppState>,
        clip_id: String,
        track_indices: Vec<usize>,
    ) -> hifishifter_kernel::models::TimelineStatePayload {
        midi::split_midi_clip_tracks(state.inner(), clip_id, track_indices)
    }
}

command! {
    pub fn export_midi_take(
        state: State<'_, AppState>,
        clip_id: String,
        output_path: String,
        note_indices: Option<Vec<usize>>,
    ) -> serde_json::Value {
        midi::export_midi_take(state.inner(), clip_id, output_path, note_indices)
    }
}

command! {
    pub fn copy_midi_take(
        state: State<'_, AppState>,
        clip_id: String,
        take_id: Option<String>,
    ) -> serde_json::Value {
        midi::copy_midi_take(state.inner(), clip_id, take_id)
    }
}

command! {
    pub fn copy_midi_notes(
        state: State<'_, AppState>,
        clip_id: String,
        take_id: Option<String>,
        indices: Vec<usize>,
    ) -> serde_json::Value {
        midi::copy_midi_notes(state.inner(), clip_id, take_id, indices)
    }
}

command! {
    pub fn paste_midi_notes(
        state: State<'_, AppState>,
        fallback_bpm: Option<f64>,
    ) -> serde_json::Value {
        midi::paste_midi_notes(state.inner(), fallback_bpm)
    }
}

command! {
    pub fn read_midi_file_notes(
        state: State<'_, AppState>,
        path: String,
        fallback_bpm: Option<f64>,
    ) -> serde_json::Value {
        midi::read_midi_file_notes(state.inner(), path, fallback_bpm)
    }
}

command! {
    pub fn read_midi_file_summary(
        state: State<'_, AppState>,
        path: String,
        fallback_bpm: Option<f64>,
    ) -> serde_json::Value {
        midi::read_midi_file_summary(state.inner(), path, fallback_bpm)
    }
}

command! {
    pub fn set_midi_pitch_source(
        state: State<'_, AppState>,
        clip_id: String,
        take_id: Option<String>,
        update: crate::state::PitchSourceUpdate,
        keep_indices: Option<Vec<usize>>,
        expected_content_hash: Option<String>,
    ) -> hifishifter_kernel::models::TimelineStatePayload {
        let request = crate::state::MidiPitchSourceRequest {
            clip_id,
            take_id,
            update,
            keep_indices,
            expected_content_hash,
        };
        midi::set_midi_pitch_source(state.inner(), request)
    }
}

command! {
    pub fn attach_midi_pitch_source(
        state: State<'_, AppState>,
        clip_id: String,
        source_clip_id: String,
        take_id: Option<String>,
        options: Option<hifishifter_kernel::midi_take::PitchSourceOptions>,
    ) -> hifishifter_kernel::models::TimelineStatePayload {
        midi::attach_midi_pitch_source(state.inner(), clip_id, source_clip_id, take_id, options)
    }
}

command! {
    pub fn bake_midi_pitch_source(
        state: State<'_, AppState>,
        request: hifishifter_kernel::state::BakePitchSourceRequest,
    ) -> hifishifter_kernel::models::TimelineStatePayload {
        midi::bake_midi_pitch_source(state.inner(), request)
    }
}

command! {
    pub fn set_midi_preview(
        state: State<'_, AppState>,
        clip_id: String,
        take_id: Option<String>,
        enabled: bool,
        gain_db: Option<f32>,
        timbre: Option<String>,
        polyphony: Option<u16>,
        channels: Option<u16>,
    ) -> hifishifter_kernel::models::TimelineStatePayload {
        midi::set_midi_preview(
            state.inner(),
            clip_id,
            take_id,
            enabled,
            gain_db,
            timbre,
            polyphony,
            channels,
        )
    }
}
