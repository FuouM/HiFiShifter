//! Arguments of the pitch-curve MIDI export, shared by the actor and direct dispatch.
//!
//! Design notes: docs/backend/hifishifter-plugin/editor/commands.md
use hifishifter_kernel::midi_export::MidiExportRequest;
use hifishifter_kernel::pitch_midi_export::PitchMidiExportPreviewRequest;
use serde_json::Value;

const MAX_TRACKS: usize = 4096;

/// The frontend wraps the arguments as `{request: ...}` (the Tauri shape); flat ones work too.
fn parse<T: serde::de::DeserializeOwned>(input: &Value) -> Result<T, String> {
    let payload = input
        .get("request")
        .filter(|value| value.is_object())
        .unwrap_or(input);
    T::deserialize(payload).map_err(|error| format!("invalid editor arguments: {error}"))
}

/// Parses and checks an export request; the errors are shown to the user.
pub(crate) fn pitch_midi_export_request_from_args(
    input: &Value,
) -> Result<MidiExportRequest, String> {
    let request: MidiExportRequest = parse(input)?;
    if request.tracks.len() > MAX_TRACKS {
        return Err("MIDI export track budget exceeded".into());
    }
    let path = std::path::Path::new(&request.output_path);
    if !path.is_absolute()
        || !path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("mid") || ext.eq_ignore_ascii_case("midi"))
    {
        return Err("an absolute .mid output path is required".into());
    }
    if !path.parent().is_some_and(std::path::Path::is_dir) {
        return Err("the output folder does not exist".into());
    }
    Ok(request)
}

pub(super) fn preview_pitch_midi_export_request_from_args(
    input: &Value,
) -> Result<PitchMidiExportPreviewRequest, String> {
    let request: PitchMidiExportPreviewRequest = parse(input)?;
    if request.tracks.len() > MAX_TRACKS {
        return Err("MIDI export track budget exceeded".into());
    }
    Ok(request)
}
