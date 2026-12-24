//! Undo history: `HistoryOp`, records, jump intents and selection restore.
//!
//! Design notes: docs/backend/hifishifter-kernel/state/model.md

use super::*;

// `pub(crate)`: `AppState::history_depths` in `app.rs` computes depth against the same limit.
pub const MAX_UNDO_HISTORY: usize = 100;

/// Type of one undoable operation (entry description in the "history" window). The history
/// stores only language-neutral keys that the frontend localizes as `history_op_<key>`; the
/// backend holds no UI text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryOp {
    // Audio blocks.
    ImportMedia,
    AddClip,
    RemoveClip,
    MoveClip,
    EditClip,
    ReplaceClipSource,
    SplitClip,
    GlueClip,
    CloseGaps,
    PitchReference,
    DuplicateClips,
    ApplyLinkedParams,
    GroupClips,
    UngroupClips,
    ToggleGroupDisabled,
    PasteObjects,
    DeleteSilence,
    // ── Take ──
    TakeSwitch,
    TakePack,
    TakeExplode,
    TakeDuplicate,
    TakeRemove,
    TakeRename,
    TakeReverse,
    TakeChannelMode,
    TakeAddMedia,
    // Tracks.
    AddTrack,
    RemoveTrack,
    DuplicateTrack,
    MoveTrack,
    EditTrack,
    // Project.
    EditProjectLength,
    EditTempo,
    EditProjectSettings,
    ImportProject,
    EditNotes,
    // Parameters / MIDI.
    ParamCurve,
    ParamRestore,
    ParamStatic,
    ParamStretch,
    ParamPaste,
    ParamBlockEdit,
    ImportMidi,
    /// Early "edit MIDI data". Kept because history records already contain such steps (old
    /// project files say `edit_midi`) and the undo list is persisted; new code never produces it.
    EditMidi,
    EditMidiNotes,
    EditMidiVelocity,
    EditMidiExpression,
    EditMidiTransform,
    EditMidiQuantize,
    EditMidiPitchSource,
    /// One-time migrations between REAPER take pitch envelopes and HiFiShifter param curves.
    HostPitchImport,
    HostPitchExport,
    ImportVocalShifter,
    // Other.
    Recording,
    Batch,
}

impl HistoryOp {
    /// Language-neutral operation key (the frontend localizes `history_op_<key>`).
    ///
    /// **A new variant needs `history_op_<key>` in all five locales**
    /// (`frontend/src/i18n/{en-US,zh-CN,zh-TW,ja-JP,ko-KR}.ts`): a missing key does not error,
    /// the undo list silently shows the bare key. `src/i18n/historyOpLabels.test.ts` scans
    /// this function and fails on missing keys.
    pub fn key(self) -> &'static str {
        match self {
            HistoryOp::ImportMedia => "import_media",
            HistoryOp::AddClip => "add_clip",
            HistoryOp::RemoveClip => "remove_clip",
            HistoryOp::MoveClip => "move_clip",
            HistoryOp::EditClip => "edit_clip",
            HistoryOp::ReplaceClipSource => "replace_clip_source",
            HistoryOp::SplitClip => "split_clip",
            HistoryOp::GlueClip => "glue_clip",
            HistoryOp::CloseGaps => "close_gaps",
            HistoryOp::PitchReference => "pitch_reference",
            HistoryOp::DuplicateClips => "duplicate_clips",
            HistoryOp::ApplyLinkedParams => "apply_linked_params",
            HistoryOp::GroupClips => "group_clips",
            HistoryOp::UngroupClips => "ungroup_clips",
            HistoryOp::ToggleGroupDisabled => "toggle_group_disabled",
            HistoryOp::PasteObjects => "paste_objects",
            HistoryOp::DeleteSilence => "delete_silence",
            HistoryOp::TakeSwitch => "take_switch",
            HistoryOp::TakePack => "take_pack",
            HistoryOp::TakeExplode => "take_explode",
            HistoryOp::TakeDuplicate => "take_duplicate",
            HistoryOp::TakeRemove => "take_remove",
            HistoryOp::TakeRename => "take_rename",
            HistoryOp::TakeReverse => "take_reverse",
            HistoryOp::TakeChannelMode => "take_channel_mode",
            HistoryOp::TakeAddMedia => "take_add_media",
            HistoryOp::AddTrack => "add_track",
            HistoryOp::RemoveTrack => "remove_track",
            HistoryOp::DuplicateTrack => "duplicate_track",
            HistoryOp::MoveTrack => "move_track",
            HistoryOp::EditTrack => "edit_track",
            HistoryOp::EditProjectLength => "edit_project_length",
            HistoryOp::EditTempo => "edit_tempo",
            HistoryOp::EditProjectSettings => "edit_project_settings",
            HistoryOp::ImportProject => "import_project",
            HistoryOp::EditNotes => "edit_notes",
            HistoryOp::ParamCurve => "param_curve",
            HistoryOp::ParamRestore => "param_restore",
            HistoryOp::ParamStatic => "param_static",
            HistoryOp::ParamStretch => "param_stretch",
            HistoryOp::ParamPaste => "param_paste",
            HistoryOp::ParamBlockEdit => "param_block_edit",
            HistoryOp::ImportMidi => "import_midi",
            HistoryOp::EditMidi => "edit_midi",
            HistoryOp::EditMidiNotes => "edit_midi_notes",
            HistoryOp::EditMidiVelocity => "edit_midi_velocity",
            HistoryOp::EditMidiExpression => "edit_midi_expression",
            HistoryOp::EditMidiTransform => "edit_midi_transform",
            HistoryOp::EditMidiQuantize => "edit_midi_quantize",
            HistoryOp::EditMidiPitchSource => "edit_midi_pitch_source",
            HistoryOp::HostPitchImport => "host_pitch_import",
            HistoryOp::HostPitchExport => "host_pitch_export",
            HistoryOp::ImportVocalShifter => "import_vocalshifter",
            HistoryOp::Recording => "recording",
            HistoryOp::Batch => "batch",
        }
    }
}

/// Selection change brought by the parameter editor's "edge stretch" gesture. A stretch both
/// changes curves (a `ParamCurve` step) and the selection range, which is a pure frontend
/// concept, so the selection snapshot is recorded **on the step that produced it** (as
/// `HistoryRecord::notes_markdown`); undo/redo then applies it blindly without position
/// inference (see docs).
///
/// Units are parameter frames: each pair is `[startFrame, frameCount]` (half-open, same shape
/// as the frontend `ParamSelection` / `get_param_frames` contract). The frame grid is a
/// project-level constant (`frame_period_ms` is always 5.0), so snapshots are independent of
/// BPM / tempo map.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParamSelectionStep {
    /// Selection before the stretch (restored on undo); an empty vector = no selection then.
    pub before: Vec<[f32; 2]>,
    /// Selection after the stretch (restored on redo).
    pub after: Vec<[f32; 2]>,
}

/// **Intent** of a history jump: which side's selection snapshot to bring back. Undo restores
/// the stepped-over step's `before`, redo its `after`; an arbitrary jump asks "what did state
/// N look like" (the position's own `after`, else the next step's `before`). The target may
/// carry snapshots on both sides (two consecutive stretches), so the caller states the
/// intent explicitly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryJumpIntent {
    /// Restore the `before` of the undone step (`target + 1`).
    Undo,
    /// Restore the `after` of the redone step (`target`).
    Redo,
    /// The target's own `after` first, else the next step's `before`.
    Jump,
}

/// Computes the parameter-editor selection to restore after jumping to `target`. `None` = the
/// step is unrelated to selection (do not touch it); `Some(vec![])` = there really was no
/// selection (clear it). The distinction is required: a stretch may have started with none.
// `pub(crate)`: `AppState` in `app.rs` rebuilds the selection note on undo/redo.
pub fn param_selection_restore_for(
    h: &TimelineHistory,
    target: usize,
    intent: HistoryJumpIntent,
) -> Option<Vec<[f32; 2]>> {
    let step_at = |position: usize| -> Option<&ParamSelectionStep> {
        h.records
            .get(position)
            .and_then(|r| r.param_selection.as_ref())
    };
    match intent {
        HistoryJumpIntent::Undo => step_at(target + 1).map(|s| s.before.clone()),
        HistoryJumpIntent::Redo => step_at(target).map(|s| s.after.clone()),
        HistoryJumpIntent::Jump => step_at(target)
            .map(|s| s.after.clone())
            .or_else(|| step_at(target + 1).map(|s| s.before.clone())),
    }
}

/// Who produced a history step. Agent-originated steps are the only ones MCP may
/// undo/redo by default; human and imported steps require explicit confirmation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HistorySource {
    #[default]
    Human,
    Agent,
    Import,
}

impl HistorySource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Human => "human",
            Self::Agent => "agent",
            Self::Import => "import",
        }
    }
}

/// One state in the history.
#[derive(Debug, Clone)]
pub struct HistoryRecord {
    /// Key of the operation that produced the state; `None` = the initial state row.
    pub label: Option<String>,
    /// When the state was formed (Unix milliseconds).
    pub at_ms: u64,
    /// Snapshot of the state; `None` only at the **current position** (it is the live timeline
    /// and is filled when leaving that position). Every other record holds a snapshot.
    pub state: Option<TimelineState>,
    /// Notebook content in this state (the notebook lives in `ProjectState`, so it is recorded
    /// here). Filled with the notebook of that moment when leaving the position.
    pub notes_markdown: Option<String>,
    /// Selection change of an "edge stretch" step; `None` = unrelated to selection (undo/redo
    /// must not touch the selection). Must be cleared when a position is **reused**: the old
    /// branch's snapshot does not belong to the new step. See docs.
    pub param_selection: Option<ParamSelectionStep>,
    /// Who created this step. Legacy records deserialize as `Human`.
    pub source: HistorySource,
    /// Optional human-readable detail (for example an Agent's edit label).
    pub detail_label: Option<String>,
}

/// Undo history: one linear **state chain** plus the current position. It replaces the old
/// two-stack model, which could not answer "what state is step k" (arbitrary jump) or "what is
/// each step called and when did it happen" (history window). Undo, redo and arbitrary jump
/// share one entry (`set_history_position`); a new operation appends after the current
/// position, and the records beyond it are naturally the redoable part.
#[derive(Debug, Clone, Default)]
pub struct TimelineHistory {
    /// `records[0]` = initial state; `records[i]` = state after the i-th operation.
    pub records: Vec<HistoryRecord>,
    /// Current index (`records[position]` is the current state).
    pub position: usize,
    /// History start time (set when new/open clears the history): the initial state row's time.
    pub started_at_ms: u64,
}

/// Reads (undoable steps, redoable steps) from the history structure.
// `pub(crate)`: `AppState::history_depths` in `app.rs` also uses it (shared after the split).
pub fn history_depths_of(h: &TimelineHistory) -> (usize, usize) {
    (
        h.position,
        h.records.len().saturating_sub(1).saturating_sub(h.position),
    )
}

/// Current time (Unix milliseconds, UTC) for the history time column and the `-UNDO`
/// companion file; time-zone conversion happens only in the frontend.
pub fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
