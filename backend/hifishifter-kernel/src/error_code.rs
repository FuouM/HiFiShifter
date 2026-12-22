//! Machine-readable error codes the app and the kernel send to the frontend.
//!
//! Each variant's `code()` is the exact string the backend sent before this enum existed
//! (byte for byte): the frontend matches on these strings (`errorCodeKey` in
//! `frontend/src/shell/statusMessages.ts` and direct comparisons), so they are part of the IPC
//! wire contract. `ErrorCode::ALL` is the complete list; `error_codes_match_the_golden_list`
//! pins it against `backend/hifishifter-kernel/tests/fixtures/error-codes.txt`, which the
//! frontend's `errorCodes.contract.test.ts` reads too.
//!
//! Only bare codes live here. Messages built with `format!` (a code plus detail) and the
//! codes of crates below the kernel (`hifishifter-clipboard`, `hifishifter-host-link`) or of the
//! plugin are out of scope.
//!
//! Design notes: docs/backend/hifishifter-kernel/error_code.md

macro_rules! error_codes {
    ($( $(#[$meta:meta])* $variant:ident => $code:literal, )*) => {
        /// A machine-readable error code (see the module docs).
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum ErrorCode {
            $( $(#[$meta])* $variant, )*
        }

        impl ErrorCode {
            /// Every code, in declaration order.
            pub const ALL: &'static [ErrorCode] = &[$(ErrorCode::$variant,)*];

            /// The wire string, unchanged from the string literal it replaced.
            pub const fn code(self) -> &'static str {
                match self {
                    $( ErrorCode::$variant => $code, )*
                }
            }

            /// Parses a wire string back into a code.
            pub fn from_code(code: &str) -> Option<Self> {
                match code {
                    $( $code => Some(ErrorCode::$variant), )*
                    _ => None,
                }
            }
        }
    };
}

error_codes! {
    // ── Project open, import and save ──
    /// Sent by app:commands/project.rs.
    FormatExtensionMismatch => "format_extension_mismatch",
    /// Sent by app:commands/reaper.rs, app:commands/vocalshifter.rs.
    ImportParseFailed => "import_parse_failed",
    /// Sent by app:commands/project_import.rs.
    ImportProjectParseFailed => "import_project_parse_failed",
    /// Sent by app:commands/vocalshifter.rs.
    ImportReadFailed => "import_read_failed",
    /// Sent by kernel:midi_import.rs.
    SummarySerializeFailed => "summary_serialize_failed",
    /// Sent by app:commands/project.rs.
    TimedBackupPathResolvesToEmpty => "timed_backup_path_resolves_to_empty",
    /// Sent by app:commands/project.rs.
    UnsupportedProjectExtension => "unsupported_project_extension",
    /// Sent by app:commands/project.rs.
    UnsupportedProjectFormat => "unsupported_project_format",
    // ── Files and paths ──
    /// Sent by kernel:editor/midi_import.rs.
    FileNotFound => "file_not_found",
    /// Sent by kernel:editor/midi_import.rs.
    InvalidGuid => "invalid_guid",
    /// Sent by app:commands/file_browser.rs, app:commands/file_browser_commands.rs.
    ProtectedPath => "protected_path",
    /// Sent by app:commands/file_browser.rs.
    VirtualPath => "virtual_path",
    // ── Export ──
    /// Sent by app:commands/synth.rs, kernel:mixdown.rs, kernel:mixdown/file_output.rs, kernel:mixdown/host_pcm.rs, kernel:mixdown/mix_clip.rs.
    ExportCancelled => "export_cancelled",
    /// Sent by app:commands/synth.rs.
    ExportTargetExists => "export_target_exists",
    /// Sent by app:commands/midi.rs.
    MidiExportEmpty => "midi_export_empty",
    /// Sent by app:commands/synth.rs.
    QuickExportFileNameRequired => "quick_export_file_name_required",
    /// Sent by app:commands/synth.rs.
    QuickExportOutputDirRequired => "quick_export_output_dir_required",
    /// Sent by kernel:interchange/reaper/export.rs.
    ReaperExportNoSupportedClips => "reaper_export_no_supported_clips",
    // ── Recording ──
    /// Sent by app:recording.rs.
    RecordingErrorAlreadyActive => "recording_error_already_active",
    /// Sent by app:recording/capture.rs.
    RecordingErrorAppCaptureUnsupported => "recording_error_app_capture_unsupported",
    /// Sent by app:recording/wasapi.rs.
    RecordingErrorAppNotFound => "recording_error_app_not_found",
    /// Sent by app:recording/capture.rs.
    RecordingErrorDeviceNotFound => "recording_error_device_not_found",
    /// Sent by app:recording.rs.
    RecordingErrorEmptyPath => "recording_error_empty_path",
    /// Sent by app:recording/capture.rs, app:recording/wasapi.rs.
    RecordingErrorLoopbackNotFound => "recording_error_loopback_not_found",
    /// Sent by app:recording/capture.rs.
    RecordingErrorNoMonitorConfig => "recording_error_no_monitor_config",
    /// Sent by app:recording/linux.rs.
    RecordingErrorPipewireMissing => "recording_error_pipewire_missing",
    /// Sent by app:recording/linux.rs.
    RecordingErrorPipewireRead => "recording_error_pipewire_read",
    /// Sent by app:recording.rs.
    RecordingErrorWriterPanic => "recording_error_writer_panic",
    // ── Notebook ──
    /// Sent by app:commands/notebook.rs.
    NotebookAssetEmpty => "notebook_asset_empty",
    /// Sent by kernel:notebook_assets.rs.
    NotebookAssetIdEmpty => "notebook_asset_id_empty",
    /// Sent by kernel:notebook_assets.rs.
    NotebookAssetIdTooLong => "notebook_asset_id_too_long",
    /// Sent by app:commands/notebook.rs.
    NotebookAssetNotFound => "notebook_asset_not_found",
    /// Sent by app:commands/notebook.rs.
    NotebookAssetTooLarge => "notebook_asset_too_large",
    /// Sent by app:commands/notebook.rs.
    NotebookExportExtensionMismatch => "notebook_export_extension_mismatch",
    /// Sent by app:commands/notebook.rs.
    NotebookFileTooLarge => "notebook_file_too_large",
    // ── MIDI ──
    /// Sent by kernel:midi_edit.rs.
    InvalidLegatoLength => "invalid_legato_length",
    /// Sent by kernel:midi_edit.rs.
    InvalidLegatoOverlap => "invalid_legato_overlap",
    /// Sent by kernel:midi_edit.rs.
    InvalidQuantizeGrid => "invalid_quantize_grid",
    /// Sent by kernel:midi_edit.rs.
    InvalidQuantizeStrength => "invalid_quantize_strength",
    /// Sent by kernel:editor/midi_import.rs.
    MidiClipboardEmpty => "midi_clipboard_empty",
    /// Sent by kernel:midi_import.rs.
    MidiEventBudgetExceeded => "midi_event_budget_exceeded",
    /// Sent by kernel:midi_import.rs.
    MidiNoteBudgetExceeded => "midi_note_budget_exceeded",
    /// Sent by kernel:state/midi.rs.
    MidiPitchReferenceSelf => "midi_pitch_reference_self",
    /// Sent by kernel:state/midi.rs.
    MidiPitchSourceEmpty => "midi_pitch_source_empty",
    /// Sent by kernel:state/midi.rs, kernel:state/takes.rs.
    MidiPitchSourceInvalidIndex => "midi_pitch_source_invalid_index",
    /// Sent by kernel:state/midi.rs.
    MidiPitchSourceMissing => "midi_pitch_source_missing",
    /// Sent by kernel:state/midi.rs, kernel:state/takes.rs.
    MidiPitchSourceStale => "midi_pitch_source_stale",
    /// Sent by kernel:midi_clipboard.rs.
    MidiSelectionEmpty => "midi_selection_empty",
    /// Sent by kernel:midi_clipboard.rs.
    MidiSmfEmpty => "midi_smf_empty",
    /// Sent by kernel:midi_edit.rs.
    MidiTakeConflict => "midi_take_conflict",
    /// Sent by kernel:midi_import.rs.
    MidiTooLarge => "midi_too_large",
    /// Sent by kernel:midi_import.rs.
    MidiTrackBudgetExceeded => "midi_track_budget_exceeded",
    /// Sent by kernel:editor/midi_import.rs.
    NoNotesInTrack => "no_notes_in_track",
    /// Sent by app:commands/midi.rs.
    NotAMidiTake => "not_a_midi_take",
    /// Sent by app:audio/silence_detect.rs.
    NoteBlocksNotReady => "note_blocks_not_ready",
    /// Sent by kernel:midi_edit.rs.
    TransposeOutOfRange => "transpose_out_of_range",
    // ── Clipboard and selection ──
    /// Sent by app:commands/vocalshifter_clipboard.rs.
    ClipboardIoError => "clipboard_io_error",
    /// Sent by kernel:midi_export.rs.
    EmptyRange => "empty_range",
    /// Sent by app:project_fragment.rs.
    NoClipsSelected => "no_clips_selected",
    /// Sent by app:commands/vocalshifter_clipboard.rs, kernel:editor/midi_import.rs.
    NoPitchLineSelected => "no_pitch_line_selected",
    /// Sent by kernel:interchange/vocalshifter/clipboard.rs.
    NoSelectedItems => "no_selected_items",
    /// Sent by app:project_fragment.rs.
    NoTracksSelected => "no_tracks_selected",
    /// Sent by app:commands/timeline_clipboard.rs.
    TimelineClipboardEmpty => "timeline_clipboard_empty",
    // ── Timeline objects ──
    /// Sent by app:commands/formant.rs, app:commands/midi.rs, app:commands/timeline.rs.
    ClipNotFound => "clip_not_found",
    /// Sent by app:commands/file_browser.rs.
    EmptyName => "empty_name",
    /// Sent by kernel:state/midi.rs.
    InvalidLengthSec => "invalid_length_sec",
    /// Sent by app:commands/file_browser.rs.
    InvalidName => "invalid_name",
    /// Sent by kernel:state/midi.rs.
    InvalidStartSec => "invalid_start_sec",
    /// Sent by app:commands/file_browser.rs.
    NameExists => "name_exists",
    /// Sent by kernel:editor/midi_import.rs.
    NoSourceSpecified => "no_source_specified",
    /// Sent by app:commands/file_browser.rs.
    NotFound => "not_found",
    /// Sent by kernel:state/midi.rs.
    TakeNotFound => "take_not_found",
    /// Sent by app:project_fragment.rs.
    TrackNotFound => "track_not_found",
    /// Sent by kernel:formant_cache.rs.
    TrimmedClipTooShort => "trimmed_clip_too_short",
    /// Sent by kernel:formant_cache.rs.
    UnsupportedChannelCount => "unsupported_channel_count",
    // ── Pitch and parameters ──
    /// Sent by kernel:editor/midi_import.rs.
    NoFramesTouched => "no_frames_touched",
    /// Sent by kernel:midi_export.rs.
    NoPitchData => "no_pitch_data",
    /// Sent by app:commands/vocalshifter_clipboard.rs.
    ParamNotApplicable => "param_not_applicable",
    /// Sent by app:commands/vocalshifter_clipboard.rs, kernel:editor/midi_import.rs.
    ParamsMissing => "params_missing",
    /// Sent by kernel:editor/midi_import.rs.
    PitchRequiresAlgo => "pitch_requires_algo",
    /// Sent by kernel:editor/midi_import.rs.
    PitchRequiresCompose => "pitch_requires_compose",
    // ── Audio sources and analysis ──
    /// Sent by app:commands/silence.rs, kernel:models.rs.
    NoAudioSource => "no_audio_source",
    /// Sent by kernel:formant_cache.rs.
    SourceAudioTooShort => "source_audio_too_short",
    /// Sent by app:commands/silence.rs.
    SourceMissing => "source_missing",
    /// Sent by kernel:formant_cache.rs.
    SourceSliceTooShort => "source_slice_too_short",
    /// Sent by kernel:formant_morph/analysis.rs (formant summary message).
    SourceTooShort => "source_too_short",
    /// Sent by kernel:formant_morph/analysis.rs (formant summary message).
    NoVoicedFrames => "no_voiced_frames",
    // ── Background work ──
    /// Sent by app:commands/playback.rs.
    BgRenderSetupPanicked => "bg_render_setup_panicked",
}

impl std::fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

impl ErrorCode {
    /// The common failure payload `{"ok": false, "error": "<code>"}`.
    pub fn failure(self) -> serde_json::Value {
        serde_json::json!({"ok": false, "error": self.code()})
    }
}

impl From<ErrorCode> for String {
    fn from(code: ErrorCode) -> Self {
        code.code().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOLDEN: &str = include_str!("../tests/fixtures/error-codes.txt");

    #[test]
    fn error_codes_match_the_golden_list() {
        let golden: Vec<&str> = GOLDEN
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .collect();
        let mut ours: Vec<&str> = ErrorCode::ALL.iter().map(|c| c.code()).collect();
        ours.sort_unstable();
        assert_eq!(
            ours, golden,
            "ErrorCode changed: update tests/fixtures/error-codes.txt in the same commit \
             (the frontend contract test reads it)"
        );
    }

    #[test]
    fn codes_are_unique_snake_case_and_round_trip() {
        let mut seen = std::collections::HashSet::new();
        for &c in ErrorCode::ALL {
            let s = c.code();
            assert!(seen.insert(s), "duplicate code {s}");
            assert!(
                s.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'),
                "{s} is not snake_case"
            );
            assert_eq!(ErrorCode::from_code(s), Some(c));
            assert_eq!(String::from(c), s);
            assert_eq!(c.to_string(), s);
            assert_eq!(c.failure(), serde_json::json!({"ok": false, "error": s}));
        }
        assert_eq!(ErrorCode::from_code("no_such_code"), None);
    }
}
