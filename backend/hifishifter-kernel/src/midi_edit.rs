//! Editing primitives of a MIDI Take (pure functions over [`MidiTakeData`] and [`MidiEditPatch`]).
//!
//! Design notes: docs/backend/hifishifter-kernel/midi_edit.md

use crate::error_code::ErrorCode;
use crate::midi_import::MidiNoteEvent;
use crate::midi_take::{MidiExpressionEvent, MidiTakeData};
use serde::{Deserialize, Serialize};

/// Semantic kind of an edit: used only for the undo-history name, not for the edit itself. It is
/// optional (`None` = unlabelled, recorded as `EditMidiNotes`), a backward-compatible addition;
/// why the frontend supplies it: see the docs page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MidiEditStep {
    /// Draw / delete / drag notes (the kind used when unlabelled).
    Notes,
    Velocity,
    Expression,
    /// Transforms: transpose, legato, humanize, time stretch, chord stamp.
    Transform,
    Quantize,
    /// Mark / unmark the take as the vocal pitch-line source.
    PitchSource,
}

impl MidiEditStep {
    /// Language-neutral history key suffix (the frontend localizes `history_op_<key>`).
    pub fn history_key(self) -> &'static str {
        match self {
            MidiEditStep::Notes => "edit_midi_notes",
            MidiEditStep::Velocity => "edit_midi_velocity",
            MidiEditStep::Expression => "edit_midi_expression",
            MidiEditStep::Transform => "edit_midi_transform",
            MidiEditStep::Quantize => "edit_midi_quantize",
            MidiEditStep::PitchSource => "edit_midi_pitch_source",
        }
    }
}

/// One edit submission. Derives `Default` so tests can write
/// `MidiEditPatch { expected_hash, ops, ..Default::default() }` and adding fields later needs no
/// change at every test construction site.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MidiEditPatch {
    /// Content hash the submitter saw. Empty = no check (internal / test calls only).
    #[serde(default)]
    pub expected_hash: String,
    #[serde(default)]
    pub ops: Vec<MidiEditOp>,
    /// Kind of this step; default = unlabelled (the command layer records `EditMidiNotes`).
    /// Omitted on serialization, so an unlabelled patch stays byte-identical to before the
    /// field existed and no snapshot comparison fails on an extra `null`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<MidiEditStep>,
}

/// One edit operation.
///
/// Field-name contract: variant names are `snake_case` and fields inside variants are
/// `camelCase`, controlled by two different serde attributes (`rename_all` and
/// `rename_all_fields`). Pinned per variant by `tests/midi_edit_op_json.rs`; renaming a field
/// requires changing that test too (rationale: see the docs page).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum MidiEditOp {
    InsertNotes {
        notes: Vec<MidiNoteEvent>,
    },
    RemoveNotes {
        indices: Vec<usize>,
    },
    UpdateNotes {
        updates: Vec<MidiNoteUpdate>,
    },
    /// Replace the whole table; mutually exclusive with other note operations.
    ReplaceNotes {
        notes: Vec<MidiNoteEvent>,
    },
    SetExpression {
        expression: Vec<MidiExpressionEvent>,
    },
    /// Explicitly sets the take's content length (source-domain seconds): the only write entry
    /// of the content length. It writes `MidiTakeData.length_sec`, not `clip.length_sec`. A value
    /// below the content end is raised to it, and both `lengthSec` and the alias `length_sec` are
    /// accepted (see the docs page).
    SetLength {
        #[serde(alias = "length_sec")]
        length_sec: f64,
    },
    SetName {
        name: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MidiNoteUpdate {
    pub index: usize,
    pub note: MidiNoteEvent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuantizeTarget {
    Start,
    End,
    Both,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LegatoMode {
    /// Extend the end to the next note's start, no overlap.
    NextNote,
    /// Extend the end to the next note's start plus a fixed overlap.
    NextNoteOverlap { overlap_sec: f64 },
    /// Set every note to a fixed length.
    FixedLength { length_sec: f64 },
}

const MAX_NOTES: usize = 1_000_000;
const MAX_OPS: usize = 100_000;

/// Validates the shape and size of a patch. Modifies no data on failure.
pub fn validate_patch(patch: &MidiEditPatch) -> Result<(), String> {
    if patch.expected_hash.len() > 256 {
        return Err("invalid_patch: expected_hash too long".into());
    }
    if patch.ops.len() > MAX_OPS {
        return Err("invalid_patch: too many operations".into());
    }
    let mut total_notes = 0usize;
    let mut replace_count = 0usize;
    for op in &patch.ops {
        match op {
            MidiEditOp::InsertNotes { notes } | MidiEditOp::ReplaceNotes { notes } => {
                total_notes = total_notes.saturating_add(notes.len());
                if matches!(op, MidiEditOp::ReplaceNotes { .. }) {
                    replace_count += 1;
                }
                for note in notes {
                    validate_note(note)?;
                }
            }
            MidiEditOp::UpdateNotes { updates } => {
                total_notes = total_notes.saturating_add(updates.len());
                for update in updates {
                    validate_note(&update.note)?;
                }
            }
            MidiEditOp::RemoveNotes { indices } => {
                total_notes = total_notes.saturating_add(indices.len());
            }
            MidiEditOp::SetExpression { expression } => {
                if expression.len() > MAX_NOTES {
                    return Err("invalid_patch: too many expression events".into());
                }
                for event in expression {
                    if !event.time_sec.is_finite() || event.time_sec < 0.0 {
                        return Err("invalid_patch: expression event time".into());
                    }
                }
            }
            MidiEditOp::SetLength { length_sec } => {
                if !length_sec.is_finite() || *length_sec < 0.0 {
                    return Err("invalid_patch: length_sec".into());
                }
            }
            MidiEditOp::SetName { name } => {
                if name.len() > 512 {
                    return Err("invalid_patch: name too long".into());
                }
            }
        }
    }
    if total_notes > MAX_NOTES {
        return Err("invalid_patch: note budget exceeded".into());
    }
    if replace_count > 1 {
        return Err("invalid_patch: replace_notes appears more than once".into());
    }
    Ok(())
}

fn validate_note(note: &MidiNoteEvent) -> Result<(), String> {
    if !note.start_sec.is_finite()
        || !note.end_sec.is_finite()
        || note.start_sec < 0.0
        || note.end_sec <= note.start_sec
    {
        return Err("invalid_patch: note time".into());
    }
    if !note.note.is_finite() || !(0.0..=127.0).contains(&note.note) {
        return Err("invalid_patch: note pitch".into());
    }
    if note.channel >= 16 || note.velocity > 127 || note.release_velocity > 127 {
        return Err("invalid_patch: note fields".into());
    }
    Ok(())
}

/// Applies a patch: apply the operations → normalize the output → recompute the content hash.
/// No partial result is returned when any step fails.
pub fn apply_patch(data: &MidiTakeData, patch: &MidiEditPatch) -> Result<MidiTakeData, String> {
    validate_patch(patch)?;

    let mut base = data.clone();
    base.normalize();
    if base.content_hash.is_empty() {
        base.refresh_hash();
    }
    if !patch.expected_hash.is_empty() && base.content_hash != patch.expected_hash {
        return Err(ErrorCode::MidiTakeConflict.code().into());
    }

    let original = base.notes.clone();
    let mut remove: Vec<usize> = Vec::new();
    let mut updates: Vec<MidiNoteUpdate> = Vec::new();
    let mut inserts: Vec<MidiNoteEvent> = Vec::new();
    let mut replacement: Option<Vec<MidiNoteEvent>> = None;
    let mut expression: Option<Vec<MidiExpressionEvent>> = None;
    let mut length: Option<f64> = None;
    let mut name: Option<String> = None;

    for op in &patch.ops {
        match op {
            MidiEditOp::InsertNotes { notes } => inserts.extend(notes.iter().copied()),
            MidiEditOp::RemoveNotes { indices } => remove.extend(indices.iter().copied()),
            MidiEditOp::UpdateNotes { updates: list } => updates.extend(list.iter().cloned()),
            MidiEditOp::ReplaceNotes { notes } => replacement = Some(notes.clone()),
            MidiEditOp::SetExpression { expression: events } => expression = Some(events.clone()),
            MidiEditOp::SetLength { length_sec } => length = Some(*length_sec),
            MidiEditOp::SetName { name: value } => name = Some(value.clone()),
        }
    }

    let has_note_mutation = !remove.is_empty() || !updates.is_empty() || !inserts.is_empty();
    if replacement.is_some() && has_note_mutation {
        return Err("invalid_patch: replace_notes is exclusive".into());
    }

    let mut next = base.clone();
    if let Some(notes) = replacement {
        next.notes = notes;
    } else {
        let mut removed = vec![false; original.len()];
        for index in remove {
            if index >= original.len() {
                return Err(format!("invalid_patch: note index {index} out of range"));
            }
            removed[index] = true;
        }
        let mut replaced: Vec<Option<MidiNoteEvent>> = vec![None; original.len()];
        for update in updates {
            if update.index >= original.len() {
                return Err(format!(
                    "invalid_patch: note index {} out of range",
                    update.index
                ));
            }
            replaced[update.index] = Some(update.note);
        }
        let mut notes = Vec::with_capacity(original.len() + inserts.len());
        for (index, note) in original.iter().enumerate() {
            if removed[index] {
                continue;
            }
            notes.push(replaced[index].unwrap_or(*note));
        }
        notes.extend(inserts);
        next.notes = notes;
    }

    if let Some(events) = expression {
        next.expression = events;
    }
    if let Some(value) = length {
        next.length_sec = value;
    }
    if let Some(value) = name {
        next.name = value;
    }

    next.normalize();
    next.refresh_hash();
    Ok(next)
}

/// Quantizes notes; with `selection == None` all notes are affected.
pub fn quantize_notes(
    data: &MidiTakeData,
    grid_sec: f64,
    target: QuantizeTarget,
    strength: f64,
    selection: Option<&[usize]>,
) -> Result<Vec<MidiNoteEvent>, String> {
    if !grid_sec.is_finite() || grid_sec <= 1e-9 {
        return Err(ErrorCode::InvalidQuantizeGrid.code().into());
    }
    if !strength.is_finite() || !(0.0..=1.0).contains(&strength) {
        return Err(ErrorCode::InvalidQuantizeStrength.code().into());
    }
    let mut notes = data.notes.clone();
    let selected = selection_set(selection, notes.len())?;
    let quantize = |value: f64| (value / grid_sec).round() * grid_sec;
    for index in selected {
        let note = &mut notes[index];
        let old_start = note.start_sec;
        let old_end = note.end_sec;
        if matches!(target, QuantizeTarget::Start | QuantizeTarget::Both) {
            let q = quantize(old_start);
            note.start_sec = old_start + (q - old_start) * strength;
        }
        if matches!(target, QuantizeTarget::End | QuantizeTarget::Both) {
            let q = quantize(old_end);
            note.end_sec = old_end + (q - old_end) * strength;
        }
        if note.end_sec <= note.start_sec + 1e-6 {
            if target == QuantizeTarget::End {
                note.end_sec = note.start_sec + 1e-6;
            } else {
                note.start_sec = (note.end_sec - 1e-6).max(0.0);
            }
        }
    }
    notes.sort_by(note_order);
    Ok(notes)
}

/// Semitone transpose. Out-of-range rejects the whole operation (not per-note clamping, which
/// would flatten the melody).
pub fn transpose_notes(
    data: &MidiTakeData,
    semitones: i32,
    selection: Option<&[usize]>,
) -> Result<Vec<MidiNoteEvent>, String> {
    let mut notes = data.notes.clone();
    let selected = selection_set(selection, notes.len())?;
    for &index in &selected {
        let note = &mut notes[index];
        let value = note.note + semitones as f32;
        if !(0.0..=127.0).contains(&value) {
            return Err(ErrorCode::TransposeOutOfRange.code().into());
        }
        note.note = value;
    }
    notes.sort_by(note_order);
    Ok(notes)
}

/// Transposes by scale degrees; `scale_notes` is a semitone set (0..11).
pub fn transpose_notes_by_scale(
    data: &MidiTakeData,
    steps: i32,
    scale_notes: &[u8],
    selection: Option<&[usize]>,
) -> Result<Vec<MidiNoteEvent>, String> {
    let mut notes = data.notes.clone();
    let selected = selection_set(selection, notes.len())?;
    for &index in &selected {
        let note = &mut notes[index];
        let value = crate::pitch_editing::transpose_midi_by_scale_steps(
            note.note as f64,
            steps as f64,
            scale_notes,
        );
        if !(value.is_finite() && (0.0..=127.0).contains(&value)) {
            return Err(ErrorCode::TransposeOutOfRange.code().into());
        }
        note.note = value as f32;
    }
    notes.sort_by(note_order);
    Ok(notes)
}

/// Legato. `selection` processes selected notes only; unselected ones are "next note" references.
pub fn legato_notes(
    data: &MidiTakeData,
    mode: LegatoMode,
    selection: Option<&[usize]>,
) -> Result<Vec<MidiNoteEvent>, String> {
    let mut notes = data.notes.clone();
    let selected = selection_set(selection, notes.len())?;
    let mut next_starts: Vec<f64> = notes.iter().map(|note| note.start_sec).collect();
    next_starts.sort_by(f64::total_cmp);
    for &index in &selected {
        let start = notes[index].start_sec;
        match mode {
            LegatoMode::NextNote | LegatoMode::NextNoteOverlap { .. } => {
                let next = next_starts
                    .iter()
                    .copied()
                    .find(|candidate| *candidate > start + 1e-9);
                let Some(next) = next else {
                    continue;
                };
                let overlap = match mode {
                    LegatoMode::NextNoteOverlap { overlap_sec } => {
                        if !overlap_sec.is_finite() || overlap_sec < 0.0 {
                            return Err(ErrorCode::InvalidLegatoOverlap.code().into());
                        }
                        overlap_sec
                    }
                    _ => 0.0,
                };
                notes[index].end_sec = (next + overlap).max(start + 1e-6);
            }
            LegatoMode::FixedLength { length_sec } => {
                if !length_sec.is_finite() || length_sec <= 0.0 {
                    return Err(ErrorCode::InvalidLegatoLength.code().into());
                }
                notes[index].end_sec = start + length_sec;
            }
        }
    }
    notes.sort_by(note_order);
    Ok(notes)
}

fn selection_set(selection: Option<&[usize]>, len: usize) -> Result<Vec<usize>, String> {
    match selection {
        None => Ok((0..len).collect()),
        Some(indices) => {
            let mut out = Vec::with_capacity(indices.len());
            for &index in indices {
                if index >= len {
                    return Err(format!("invalid_selection: index {index} out of range"));
                }
                if !out.contains(&index) {
                    out.push(index);
                }
            }
            Ok(out)
        }
    }
}

fn note_order(a: &MidiNoteEvent, b: &MidiNoteEvent) -> std::cmp::Ordering {
    a.start_sec
        .total_cmp(&b.start_sec)
        .then_with(|| a.note.total_cmp(&b.note))
        .then_with(|| a.channel.cmp(&b.channel))
}

#[cfg(test)]
mod tests;
