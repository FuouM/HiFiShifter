use crate::midi_import::MidiNoteEvent;
use crate::project::CustomScale;
use crate::state::ClipFormantMorph;
use crate::time_stretch::UserStretchAlgorithm;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct PitchRange {
    pub min: f32,
    pub max: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ProjectMetaPayload {
    pub name: String,
    pub path: Option<String>,
    pub dirty: bool,
    pub recent: Vec<String>,
    pub notes_markdown: String,
    pub base_scale: String,
    pub use_custom_scale: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_scale: Option<CustomScale>,
    pub beats_per_bar: u32,
    pub time_signature_denominator: u32,
    pub grid_size: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stretch_algorithm_override: Option<UserStretchAlgorithm>,
    /// Whether saving the project also writes the UNDO record data (project-level switch).
    pub save_undo_history: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hifigan_mel_stretch_override: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct TimelineTrack {
    pub id: String,
    pub name: String,
    pub parent_id: Option<String>,
    pub depth: Option<u32>,
    pub child_track_ids: Option<Vec<String>>,
    pub muted: bool,
    pub solo: bool,
    pub volume: f32,

    pub compose_enabled: bool,
    pub pitch_analysis_algo: String,

    /// Track theme color, hex string such as "#4f8ef7".
    #[serde(default)]
    pub color: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct TimelineClipTake {
    pub id: String,
    #[serde(default)]
    pub name: String,
    pub gain: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_path_relative: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_sec: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_frames: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_sample_rate: Option<u32>,
    pub source_start_sec: f64,
    pub source_end_sec: f64,
    pub playback_rate: f32,
    pub reversed: bool,
    pub loop_enabled: bool,
    /// Channel mode: 0..=4 aligned with REAPER CHANMODE (0 normal / 1 swap / 2 mix / 3 left only /
    /// 4 right only).
    pub channel_mode: i32,
    /// Source file channel count (None when unknown; fallback for the frontend waveform lanes
    /// and badge).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_channels: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub midi_note_data: Option<Vec<MidiNoteEvent>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub midi_fill_gaps: Option<bool>,
    /// MIDI content kind (`midi_take` / `pitch_reference`); not a role.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub midi_content_kind: Option<String>,
    /// Derivation rules of the pitch source (I20); `None` = not a source, orthogonal to the content
    /// kind. Rules (3 scalars: `channels` / `flatten` / `fill_gaps`) are sent instead of a boolean
    /// or the result, three orders of magnitude smaller than the flattened segments.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub midi_pitch_source: Option<crate::midi_take::PitchSourceState>,
    /// "From MIDI clip" provenance (`None` = the pitch line comes from this take's own notes).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub midi_pitch_reference: Option<MidiPitchReferencePayload>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub midi_take_note_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub midi_take_length_sec: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub midi_take_note_data: Option<Vec<MidiNoteEvent>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub midi_preview_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub midi_preview_gain_db: Option<f32>,
    /// MIDI content hash (short string). Lite payloads carry it so the editor can tell whether its
    /// cache is stale; full content is read on demand via `get_midi_take`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub midi_take_content_hash: Option<String>,
    /// Source-domain syllable spans; the frontend derives parameter blocks from them without
    /// redoing time mapping.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub syllable_spans_sec: Option<Vec<[f64; 2]>>,
    /// Parallel array of representative MIDI notes for `syllable_spans_sec`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub syllable_notes: Option<Vec<Option<f32>>>,
    /// Source window actually covered by the persisted analysis.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub syllable_analysis_window_sec: Option<[f64; 2]>,
    /// Stable full-source event ids parallel to `syllable_spans_sec`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub syllable_event_ids: Option<Vec<String>>,
    /// Frozen GAME full-source baseline; lite payloads must carry it too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game_block_baseline: Option<crate::param_blocks::GameBlockBaseline>,
}

impl TimelineClipTake {
    /// Converts a Take projection; `include_midi` only controls whether MIDI notes are sent. The
    /// syllable spans of parameter blocks are not MIDI content and lite polling must carry them,
    /// or every routine refresh would look "not analyzed yet" and trigger a slow-lane analysis.
    pub fn from_take(take: &crate::state::ClipTake, include_midi: bool) -> Self {
        Self {
            id: take.id.clone(),
            name: take.name.clone(),
            gain: take.gain,
            source_path: take.source_path.clone(),
            source_path_relative: take.source_path_relative.clone(),
            duration_sec: take.duration_sec,
            duration_frames: take.duration_frames,
            source_sample_rate: take.source_sample_rate,
            source_start_sec: take.source_start_sec,
            source_end_sec: take.source_end_sec,
            playback_rate: take.playback_rate,
            reversed: take.reversed,
            loop_enabled: take.loop_enabled,
            channel_mode: crate::channel_mode::TakeChannelMode::normalize_raw(take.channel_mode),
            source_channels: take.source_channels,
            midi_note_data: if include_midi {
                take.midi_note_data.clone()
            } else {
                None
            },
            midi_fill_gaps: if take.midi_note_data.is_some() {
                Some(take.midi_fill_gaps)
            } else {
                None
            },
            midi_content_kind: take.midi_content_kind().map(|kind| match kind {
                crate::state::MidiContentKind::MidiTake => "midi_take".to_string(),
                crate::state::MidiContentKind::PitchReference => "pitch_reference".to_string(),
            }),
            midi_pitch_source: take.midi_take.as_ref().map(|data| data.pitch_source),
            // A single take does not know which clip references it, so the name stays empty; the
            // clip-level payload (`state::payload`) resolves it to the source clip name.
            midi_pitch_reference: take
                .midi_take
                .as_ref()
                .and_then(|data| data.pitch_reference())
                .and_then(|target| MidiPitchReferencePayload::from_target(target, None)),
            midi_take_note_count: take.midi_take.as_ref().map(|data| data.notes.len()),
            midi_take_length_sec: take
                .midi_take
                .as_ref()
                .map(|data| data.effective_length_sec()),
            midi_take_note_data: if include_midi {
                take.midi_take.as_ref().map(|data| data.notes.clone())
            } else {
                None
            },
            midi_preview_enabled: take.midi_take.as_ref().map(|data| data.preview.enabled),
            midi_preview_gain_db: take.midi_take.as_ref().map(|data| data.preview.gain_db),
            // Empty string = "no hash yet" (cache keys are not persisted); map to None so the
            // frontend uses its fallback criterion (see the same field in state/payload.rs).
            midi_take_content_hash: take
                .midi_take
                .as_ref()
                .map(|data| data.content_hash.clone())
                .filter(|hash| !hash.is_empty()),
            // Syllable spans are frontend input of parameter blocks, not MIDI content. They must
            // be sent in lite polling too, or routine refreshes treat the just-written cache as
            // "not analyzed" and trigger endless re-analysis (the editor appears frozen).
            syllable_spans_sec: take.syllable_analysis.as_ref().map(|a| {
                a.source_spans_sec
                    .iter()
                    .map(|span| [span.start_sec, span.end_sec])
                    .collect()
            }),
            syllable_notes: take.syllable_analysis.as_ref().map(|a| {
                a.source_spans_sec
                    .iter()
                    .map(|span| span.midi_note)
                    .collect()
            }),
            syllable_analysis_window_sec: take
                .syllable_analysis
                .as_ref()
                .map(|a| a.analyzed_window_sec),
            syllable_event_ids: take.syllable_analysis.as_ref().map(|a| {
                a.source_spans_sec
                    .iter()
                    .map(|span| {
                        span.event_id.clone().unwrap_or_else(|| {
                            crate::pitch_analysis::source_event_id(span.start_sec, span.end_sec)
                        })
                    })
                    .collect()
            }),
            game_block_baseline: take.game_block_baseline.clone(),
        }
    }
}

impl From<&crate::state::ClipTake> for TimelineClipTake {
    fn from(take: &crate::state::ClipTake) -> Self {
        Self::from_take(take, true)
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct TimelineClip {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_id: Option<String>,
    pub track_id: String,
    pub name: String,
    pub start_sec: f64,
    pub length_sec: f64,
    pub color: String,

    /// All takes (the active take's cache fields are excluded to avoid re-sending waveforms etc.).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub takes: Vec<TimelineClipTake>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_take_id: Option<String>,

    pub source_path: Option<String>,
    pub source_path_relative: Option<String>,
    pub duration_sec: Option<f64>,
    pub duration_frames: Option<u64>,
    pub source_sample_rate: Option<u32>,
    pub waveform_preview: Option<Vec<f32>>,
    pub pitch_range: Option<PitchRange>,

    /// Take-level gain (active take projection; edited in the take properties panel).
    pub gain: Option<f32>,
    /// Item-level gain (edited by the timeline knob; REAPER `D_VOL`). Listed separately because
    /// REAPER's item gain and take gain are two knobs, and any on-screen gain readout must say
    /// which layer it is, or it shows "knob at 0 dB but sound at -6 dB".
    pub clip_gain: Option<f32>,
    pub muted: Option<bool>,
    pub source_start_sec: Option<f64>,
    pub source_end_sec: Option<f64>,
    pub playback_rate: Option<f32>,
    /// Clip-level playback rate; effective rate = clip_playback_rate x active take playback_rate.
    pub clip_playback_rate: Option<f32>,
    pub reversed: Option<bool>,
    /// Channel mode (active take projection): 0..=4 aligned with REAPER CHANMODE.
    pub channel_mode: Option<i32>,
    /// Source file channel count (active take projection; None when unknown).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_channels: Option<u16>,
    /// Loop source property: beyond the source media interval, content wraps periodically.
    #[serde(default)]
    pub loop_enabled: bool,
    /// Snap offset (seconds) relative to the clip start, default 0; filled with 0 for old projects.
    pub snap_offset_sec: Option<f64>,
    pub fade_in_sec: Option<f64>,
    pub fade_out_sec: Option<f64>,
    /// REAPER float shape id (integers 0..6 are the seven standard presets; fractional variants
    /// pass through).
    pub fade_in_shape: Option<f64>,
    pub fade_out_shape: Option<f64>,
    /// Curvature (REAPER D_FADEINDIR), range [-1, 1].
    pub fade_in_dir: Option<f64>,
    pub fade_out_dir: Option<f64>,
    /// Auto crossfade length (seconds), stored apart from the manual fades
    /// (fade_in_sec/fade_out_sec).
    pub auto_fade_in_sec: Option<f64>,
    pub auto_fade_out_sec: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub formant_morph: Option<ClipFormantMorphPayload>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub midi_note_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub midi_note_data: Option<Vec<MidiNoteEvent>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub midi_fill_gaps: Option<bool>,
    /// MIDI content kind (`midi_take` / `pitch_reference`); not a role.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub midi_content_kind: Option<String>,
    /// Derivation rules of the pitch source (I20); `None` = not a source, orthogonal to the content
    /// kind. Rules (3 scalars: `channels` / `flatten` / `fill_gaps`) are sent instead of a boolean
    /// or the result, three orders of magnitude smaller than the flattened segments.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub midi_pitch_source: Option<crate::midi_take::PitchSourceState>,
    /// "From MIDI clip" provenance (`None` = the pitch line comes from this take's own notes).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub midi_pitch_reference: Option<MidiPitchReferencePayload>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub midi_take_note_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub midi_take_length_sec: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub midi_take_note_data: Option<Vec<MidiNoteEvent>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub midi_preview_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub midi_preview_gain_db: Option<f32>,
    /// MIDI content hash (short string). Lite payloads carry it so the editor can tell whether its
    /// cache is stale; full content is read on demand via `get_midi_take`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub midi_take_content_hash: Option<String>,
    /// Source file path of the MIDI content (only file-imported Takes). Used by "split by track" to
    /// re-read the original file; clipboard sources and old projects lack it and the frontend hides
    /// the split entry instead of letting the command fail on click.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub midi_source_path: Option<String>,
}

/// "From MIDI clip" provenance (clip-level payload): one payload serves both the banner ("from
/// Bass") and the clip header badge, two drawings of the same fact, so the frontend need not search
/// the clip array just to get a name.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct MidiPitchReferencePayload {
    pub clip_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub take_id: Option<String>,
    /// Source clip name (resolved display name); `None` when the source clip was deleted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_name: Option<String>,
}

impl MidiPitchReferencePayload {
    /// Builds the payload from a take's provenance; `source_name` is resolved by the caller (the
    /// kernel knows clip names, a single take does not know who references it).
    pub fn from_target(
        target: &crate::midi_take::PitchSourceTarget,
        source_name: Option<String>,
    ) -> Option<Self> {
        Some(Self {
            clip_id: target.clip_id()?.to_string(),
            take_id: target.take_id().map(str::to_string),
            source_name,
        })
    }
}
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct ClipFormantMorphPayload {
    pub enabled: bool,
    pub target_f1_hz: f64,
    pub target_f2_hz: f64,
    pub strength: f64,
}

impl From<&ClipFormantMorph> for ClipFormantMorphPayload {
    fn from(value: &ClipFormantMorph) -> Self {
        Self {
            enabled: value.enabled,
            target_f1_hz: value.target_f1_hz,
            target_f2_hz: value.target_f2_hz,
            strength: value.strength,
        }
    }
}

/// Source-file change detection result: when the user returns to the window, checks whether
/// imported media was replaced or deleted externally.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct SourceFileChangePayload {
    pub clip_id: String,
    pub clip_name: String,
    pub source_path: String,
    /// "deleted" | "modified"
    pub change: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct CheckSourceFilesChangedPayload {
    pub changed: Vec<SourceFileChangePayload>,
}

/// Match mode of "search folder".
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum SearchSourceFileMode {
    /// Exact file-name match: search by the source file's full name (with extension).
    #[serde(rename = "file_name")]
    ByFileName,
    /// Extension + hash match: scan all files with the same extension and match by content
    /// fingerprint.
    #[serde(rename = "extension_hash")]
    ByExtensionHash,
}

/// Candidate source file found by file-name search.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct SourceFileMatchCandidatePayload {
    /// Absolute path of the candidate file.
    pub path: String,
    /// Whether the content fingerprint exactly matches the project's recorded source file.
    pub exact_hash: bool,
}

/// Return payload of the batch candidate-source search, keyed by clip_id.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct SearchSourceFileMatchesPayload {
    pub matches: std::collections::HashMap<String, Vec<SourceFileMatchCandidatePayload>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TempoScalePayload {
    pub key: Option<String>,
    pub name: Option<String>,
    pub notes: Option<Vec<u8>>,
}

/// Tempo Map change point (frontend payload, camelCase; also the `set_timeline_tempo_map`
/// argument). A null time-signature numerator/denominator means "follow the previous one".
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TempoPointPayload {
    pub id: String,
    pub position_sec: f64,
    pub bpm: f64,
    pub numerator: Option<u32>,
    pub denominator: Option<u32>,
    pub scale: Option<TempoScalePayload>,
}

// -- silence detection payloads --

/// Silence detection options (one-to-one with SilenceDetectOptions in audio/silence_detect.rs).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SilenceDetectOptionsPayload {
    /// "rms" (default) | "peak".
    #[serde(default)]
    pub method: String,
    /// Threshold in dBFS (-96..-6).
    #[serde(default)]
    pub threshold_db: f64,
    /// Adaptive threshold (estimated noise floor + 6 dB, ignoring threshold_db).
    #[serde(default)]
    pub adaptive: bool,
    /// Minimum silence duration (ms).
    #[serde(default)]
    pub min_silence_ms: f64,
    /// Minimum sounding duration (ms, 0 = off).
    #[serde(default)]
    pub min_sound_ms: f64,
    /// Padding to keep (ms).
    #[serde(default)]
    pub padding_ms: f64,
    /// Cut fade (ms, 0 = off).
    #[serde(default)]
    pub cut_fade_ms: f64,
    /// Action: "close" (cut and close the gap, default) | "keep" (cut, keep the gap) | "split"
    /// (split only).
    #[serde(default)]
    pub action: String,
    /// Whether fully silent clips are deleted.
    #[serde(default = "default_true_value")]
    pub delete_silent_clips: bool,
    /// Cross-take sync: true = the union of all Takes' silence decides the cuts; false = active
    /// Take only.
    #[serde(default)]
    pub sync_all_takes: bool,
}

fn default_true_value() -> bool {
    true
}

/// One silent span (anchored in absolute timeline seconds).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SilenceRegionPayload {
    pub start_sec: f64,
    pub end_sec: f64,
}

/// Silence analysis report of one Clip.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipSilenceReportPayload {
    pub clip_id: String,
    pub ok: bool,
    /// Skip / failure reason: "no_audio_source" | "source_missing" | other backend message.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    pub fully_silent: bool,
    pub total_silent_sec: f64,
    pub regions: Vec<SilenceRegionPayload>,
}

/// Result of `analyze_clip_silence` (dry-run preview).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SilenceAnalyzeResultPayload {
    pub ok: bool,
    pub reports: Vec<ClipSilenceReportPayload>,
}

/// Result of `remove_clip_silence`: whole timeline snapshot + report + selection hint.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveSilenceResultPayload {
    pub ok: bool,
    pub timeline: TimelineStatePayload,
    pub reports: Vec<ClipSilenceReportPayload>,
    /// Ids of clips that still exist after processing (for the frontend to restore selection).
    pub kept_clip_ids: Vec<String>,
    pub removed_clip_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct TimelineStatePayload {
    pub ok: bool,
    pub tracks: Vec<TimelineTrack>,
    pub clips: Vec<TimelineClip>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_clip_ids: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_track_ids: Option<Vec<String>>,
    pub selected_track_id: Option<String>,
    pub selected_clip_id: Option<String>,
    pub bpm: f64,
    pub playhead_sec: f64,
    pub project_sec: Option<f64>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectMetaPayload>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub missing_files: Option<Vec<String>>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disabled_group_ids: Vec<String>,

    /// Tempo Map (None = no Tempo Map). Always serialized so the frontend can tell "no Tempo Map".
    #[serde(default)]
    pub tempo_map: Option<Vec<TempoPointPayload>>,

    /// Undo stack depth (steps currently undoable). Filled only by history-related responses
    /// (`undo_timeline` / `redo_timeline` / `begin_undo_group` / `get_history_state`); other
    /// commands keep `None` and the frontend keeps its last known value. Depth changes are also
    /// broadcast as the `history_state` event (each checkpoint / history clear), which greys out
    /// the undo/redo menu items.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undo_depth: Option<usize>,

    /// Redo stack depth (steps currently redoable); same semantics as `undo_depth`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redo_depth: Option<usize>,

    /// Notebook content of the undo/redo target step. The notebook lives in `ProjectState`, not
    /// `TimelineState`, so it must be returned separately; `None` means the frontend keeps its
    /// value. Only `undo_timeline` / `redo_timeline` / `set_history_position` fill it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes_markdown: Option<String>,

    /// Parameter-editor selection to restore after undo/redo/jump (`[[startFrame, frameCount],
    /// ...]` in frames), taken from the selection snapshot of the crossed step
    /// (`HistoryRecord::param_selection`, like `notes_markdown`); only steps that also change the
    /// selection (such as edge stretch) have it, otherwise `None` and the frontend leaves the
    /// current selection alone. Units are the project frame grid (`frame_period_ms`), independent
    /// of BPM / Tempo Map. An empty array means "there really was no selection" (clear it), which
    /// differs from `None` (this step is unrelated to selection).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub param_selection_restore: Option<Vec<[f32; 2]>>,

    /// Timeline version of this payload (monotonic, see `AppState::timeline_payload`). The payload
    /// carries its version because polling and edit replies arrive out of order in the WebView
    /// (notably on mobile); the old global `_latestEditRequestId` slot made different actions
    /// invalidate each other (a split reply overridden by a later volume reply), while a version
    /// reduces the decision to one comparison. Optional: an old backend omits it and the frontend
    /// takes the compatibility branch; a missing field must not be treated as 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,

    /// Parameter-model version of this payload (advances only when parameters/geometry really
    /// change). Separate from revision: revision answers "which payload is newer" (advances on
    /// every reply), `params_revision` answers "must the curves be re-fetched". The frontend once
    /// treated them as equal, so any timeline refresh made the parameter editor re-fetch the
    /// whole window (field reading `ui.fetch.repeat`: 6 times per second for the same window).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params_revision: Option<u64>,

    /// Scope of this payload: `clips` describes only these clips and other entries keep their
    /// values; `None` = full (identical to the old behavior). Needed because "batch edit two clips"
    /// used to return the whole project with full `midi_take_note_data` per clip (4-6 MB for a 50k
    /// note take), all deserialized on the WebView main thread. Not a lite payload, which drops
    /// `midi_note_data` / `waveform_preview` and needs a hash-backfill fallback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope_clip_ids: Option<Vec<String>>,
}

/// Return payload of `open_project`. Besides the timeline state it may carry a confirmation that
/// the project file is newer than this program; then the backend has not loaded the project yet and
/// the frontend shows a warning and calls `open_project` again with `force = true` after the user
/// confirms.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct OpenProjectPayload {
    #[serde(flatten)]
    pub timeline: TimelineStatePayload,
    /// Concrete reason for an open failure (missing file / no permission / parse failure), for
    /// display.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_version_too_new: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_file_version: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_project_file_version: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct RuntimeInfoPayload {
    pub ok: bool,
    pub device: String,
    pub model_loaded: bool,
    pub audio_loaded: bool,
    pub has_synthesized: bool,
    pub is_playing: Option<bool>,
    pub playback_target: Option<String>,
    pub timeline: Option<TimelineStatePayload>,
    /// Display name of the execution provider the live vocoder session is
    /// actually running on, e.g. "CoreML", "WebGPU", "DirectML" or "CPU".
    /// Empty until the first session has been built (or after an EP switch
    /// that has not been picked up by a render yet).
    pub gpu_backend: String,
    /// Build identity (`{version, commit, commitShort, dirty, repoUrl, host}`). Carried in runtime
    /// state so the frontend (about / MIDI info dialogs) can show the short hash; otherwise "I
    /// installed the new package but behavior is old" could only be ruled out by reading logs.
    pub build: serde_json::Value,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct ModelConfigPayload {
    pub ok: bool,
    pub config: ModelConfig,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct ModelConfig {
    pub audio_sample_rate: u32,
    pub audio_num_mel_bins: u32,
    pub hop_size: u32,
    pub fmin: f32,
    pub fmax: f32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct PlaybackStatePayload {
    pub ok: bool,
    pub is_playing: bool,
    /// Transport waiting in place for rendering: is_playing=true but the engine position is frozen
    /// (playback starts/continues automatically when background rendering completes). Frontend
    /// polling skips latency extrapolation and freezes the play cursor.
    pub waiting_for_render: bool,
    pub target: Option<String>,
    pub base_sec: f64,
    pub position_sec: f64,
    pub duration_sec: f64,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ParamReferenceKind {
    SourceCurve,
    DefaultValue,
}

/// Three states of the original (dashed) line, so the frontend can tell "none", "old" and "of the
/// current layout". `analysis_pending` cannot be reused: it answers "has re-assembly finished",
/// merging Absent and Stale into one `true`. Only pitch carries it: the original line is a
/// pitch-specific concept (dyn baselines trace their own `dyn_orig_key`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ParamOrigState {
    /// This root has no original-line data yet; the frontend draws nothing.
    Absent,
    /// The curve describes the previous layout: drawn (faded) and rendered as usual.
    Stale,
    /// The curve matches the current layout.
    Ready,
}

impl From<crate::state::OriginalPitchState> for ParamOrigState {
    fn from(state: crate::state::OriginalPitchState) -> Self {
        match state {
            crate::state::OriginalPitchState::Absent => ParamOrigState::Absent,
            crate::state::OriginalPitchState::Ready => ParamOrigState::Ready,
            crate::state::OriginalPitchState::Stale { .. } => ParamOrigState::Stale,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct ParamFramesPayload {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub geometry_signature: Option<String>,
    pub ok: bool,
    pub root_track_id: String,
    pub param: String,
    pub frame_period_ms: f64,
    pub start_frame: u32,
    pub orig: Vec<f32>,
    pub edit: Vec<f32>,
    /// Explicit-edit bitmap aligned frame by frame with `orig`/`edit` (carried by PFB2 and JSON).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub edited: Vec<bool>,
    #[serde(default)]
    pub authority_revision: u64,
    #[serde(default)]
    pub baseline_revision: u64,
    #[serde(default)]
    pub geometry_revision: u64,
    /// Binary-encoded curve data (returned when the request has `binary=true`).
    ///
    /// Protocol: `commands/params.rs::encode_param_frames_binary`, paired with the frontend
    /// `paramFramesBinaryCodec.ts`. `orig`/`edit` are empty when enabled.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub binary: Option<String>,
    pub reference_kind: ParamReferenceKind,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub analysis_pending: Option<bool>,

    /// Original-line state (pitch only, see [ParamOrigState]). Coexists with analysis_pending (a
    /// process reading) because this is the conclusion "which layout this line belongs to":
    /// Stale is drawn faded, Absent is drawn empty. Missing (old backend / non-pitch) counts as
    /// Ready.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub orig_state: Option<ParamOrigState>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub analysis_progress: Option<f32>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub pitch_edit_user_modified: Option<bool>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub pitch_edit_backend_available: Option<bool>,

    /// Dynamics (DYN) "undrawn" bitmap (returned only for `with_sentinel=true`): `true` = no user
    /// data for the frame (sentinel / missing curve), `edit` holds the resolved baseline. Batch
    /// operations (smooth/quantize/average/drag/paste) write undrawn frames back as the sentinel,
    /// so "follow the original" is not materialized into an explicit target (which would stop
    /// following after baseline re-analysis).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edit_sentinel: Option<Vec<bool>>,

    /// Provenance key of the clip geometry the returned `orig` (DYN baseline) is based on
    /// (`build_root_dyn_key`; only for `param == "dyn"` with a full cache hit). During a drag the
    /// clip geometry changes optimistically only in the frontend Redux while the backend geometry
    /// is frozen, so the baseline is the pre-press geometry and the parameter editor warps it
    /// locally (see `loudnessGeometryWarp`). When to stop warping cannot be guessed from fetch
    /// sequence numbers (commit bumps `paramsEpoch` before the backend writes); the fact is the
    /// key: key changed <=> the baseline's geometry changed, so removing the warp and landing the
    /// snapshot happen in one render, with no flash on release.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dyn_orig_key: Option<String>,

    /// The requested `frame_count` was truncated by the server cap (fewer points returned). The
    /// backend needs a cap (a full `u32` frame_count would preallocate about 50 GB across the three
    /// output Vecs and abort), but "truncated" looks like "no data here" in the reply, so the
    /// frontend uses this to shrink the window / enlarge the stride instead of drawing the gap as
    /// silence.
    #[serde(default, skip_serializing_if = "is_false")]
    pub truncated: bool,
}

/// `skip_serializing_if` predicate: `false` is not written to JSON (same as "old backend omits
/// the field").
fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct StaticParamValuePayload {
    pub ok: bool,
    pub root_track_id: String,
    pub param: String,
    pub value: f64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct ProcessAudioPayload {
    pub ok: bool,
    pub audio: Option<ProcessedAudio>,
    pub feature: Option<AudioFeature>,
    pub timeline: Option<TimelineStatePayload>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct ProcessedAudio {
    pub path: String,
    pub sample_rate: u32,
    pub duration_sec: f64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct AudioFeature {
    pub mel_shape: Option<Vec<u32>>,
    pub f0_frames: Option<u32>,
    pub segment_count: Option<u32>,
    pub segments_preview: Option<Vec<Vec<f32>>>,
    pub waveform_preview: Option<Vec<f32>>,
    pub pitch_range: Option<PitchRange>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct SynthesizePayload {
    pub ok: bool,
    pub sample_rate: u32,
    pub num_samples: u32,
    pub duration_sec: f64,
}

/// Per-Take detail of the fake-stereo scan.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct FakeStereoScanEntry {
    pub clip_id: String,
    pub take_id: String,
    pub name: String,
    /// Verdict reason: `mono` / `fakeStereo` / `trueStereo` / `pending` / `policyOff` /
    /// `forcedMono` / `noSource` (see `channel_policy::ChannelScanOutcome`).
    pub verdict: String,
    /// Channel mode actually written this time (`None` = unchanged).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub applied_mode: Option<i32>,
    /// Diagnostic evidence for true stereo: fraction of out-of-tolerance samples (`trueStereo`
    /// only). `0.0001` is likely codec residue (a looser tolerance would fold it), `0.4` is really
    /// stereo; the user's only basis for adjusting the tolerance.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub violating_ratio: Option<f64>,
    /// Maximum absolute difference observed for true stereo (full scale is 1).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_abs_diff: Option<f32>,
}

/// Fake-stereo scan result.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct FakeStereoScanPayload {
    pub ok: bool,
    /// Takes checked.
    pub scanned: usize,
    /// Takes actually folded to mono (in `dry_run`, the number that would be folded).
    pub converted: usize,
    /// Takes with no conclusion this time (source missing / undecodable / incomplete coverage);
    /// distinct from "mono, nothing to do": they are marked "retry" and re-judged on next project
    /// open.
    pub pending: usize,
    pub entries: Vec<FakeStereoScanEntry>,
    /// Source file paths to retry (deduplicated), for the UI hint "these files could not be read
    /// this time".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending_files: Option<Vec<String>>,
    /// Where candidates went; explains why there is no candidate when `scanned == 0`.
    pub eligibility: FakeStereoScanEligibility,
}

/// Candidate screening statistics (backend `channel_scan::ScanEligibility`). "0 Takes" has quite
/// different causes (selection does not match the backend, selected clips have no audio source,
/// all were explicitly set by the user); without these numbers they look identical in the UI.
#[derive(Debug, Clone, Copy, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct FakeStereoScanEligibility {
    /// Total clips in the project (unaffected by selection filtering).
    pub project_clips: usize,
    /// Clips matching the filter.
    pub matched_clips: usize,
    /// Takes checked among those clips.
    pub takes_seen: usize,
    /// Skipped for having no audio source.
    pub skipped_no_source: usize,
    /// Skipped because the user explicitly set a channel mode (automatic scans only).
    pub skipped_user_seal: usize,
    /// Takes that carry a user setting but were included by this explicit command.
    pub overrode_user_seal: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The wire field names of the fake-stereo scan payload are a hard frontend/backend contract.
    /// Lesson: these structs use `rename_all = "snake_case"` while the frontend once read camelCase
    /// (`eligibility.matchedClips`); the mismatch gave `undefined`, defaulted to 0 by `?? 0`, and
    /// the UI showed "unknown reason" as "selected audio blocks not found", a false statement with
    /// no compile-time signal. Only asserting the real JSON keys here catches it.
    #[test]
    fn fake_stereo_scan_payload_wire_keys_are_pinned() {
        let payload = FakeStereoScanPayload {
            ok: true,
            scanned: 3,
            converted: 1,
            pending: 2,
            entries: vec![FakeStereoScanEntry {
                clip_id: "c1".into(),
                take_id: "t1".into(),
                name: "V".into(),
                verdict: "trueStereo".into(),
                applied_mode: Some(2),
                violating_ratio: Some(0.5),
                max_abs_diff: Some(0.1),
            }],
            pending_files: Some(vec!["a.wav".into()]),
            eligibility: FakeStereoScanEligibility {
                project_clips: 2,
                matched_clips: 1,
                takes_seen: 3,
                skipped_no_source: 1,
                skipped_user_seal: 1,
                overrode_user_seal: 0,
            },
        };
        let value = serde_json::to_value(&payload).expect("serialize");

        // Top level: the frontend reads `scanned` / `converted` / `pending` / `pending_files`.
        for key in [
            "ok",
            "scanned",
            "converted",
            "pending",
            "entries",
            "pending_files",
            "eligibility",
        ] {
            assert!(value.get(key).is_some(), "载荷必须带 `{key}` 键");
        }
        assert_eq!(value["scanned"], serde_json::json!(3));
        assert_eq!(value["pending_files"], serde_json::json!(["a.wav"]));

        // Per-entry detail: the frontend reads `max_abs_diff` / `applied_mode` (snake_case!).
        let entry = &value["entries"][0];
        for key in [
            "clip_id",
            "take_id",
            "name",
            "verdict",
            "applied_mode",
            "violating_ratio",
            "max_abs_diff",
        ] {
            assert!(entry.get(key).is_some(), "明细必须带 `{key}` 键");
        }

        // Eligibility stats: the frontend reads `matched_clips` / `takes_seen` / `skipped_*`.
        let eligibility = &value["eligibility"];
        for key in [
            "project_clips",
            "matched_clips",
            "takes_seen",
            "skipped_no_source",
            "skipped_user_seal",
            "overrode_user_seal",
        ] {
            assert!(eligibility.get(key).is_some(), "统计必须带 `{key}` 键");
        }
    }
}
