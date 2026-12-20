//! `TimelineState` MIDI edit command layer: finds the take, applies a patch, writes back the
//! active projection and legacy mirror, returns the new snapshot. Shared by the standalone
//! app and the plugin command layer. Pure edit primitives live in [`crate::midi_edit`].
//!
//! Design notes: docs/backend/hifishifter-kernel/state/midi.md

use super::clip_policy::ClipPolicy;
use super::model::*;
use crate::error_code::ErrorCode;
use crate::midi_edit::{apply_patch, MidiEditPatch};
use crate::midi_import::MidiNoteEvent;
use crate::midi_take::{
    ExpressionRoundTrip, MidiExpressionEvent, MidiTakeData, PitchSourceOptions, PitchSourceState,
};
use serde::{Deserialize, Serialize};

/// One request to set the pitch source (I20). The source switch and the "only these notes"
/// selection travel in one command so the action is a single undo step.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PitchSourceUpdate {
    /// Switch patch; `None` leaves the switch unchanged. Kept separate from the rules so
    /// turning the source off never forgets them.
    #[serde(default)]
    pub enabled: Option<bool>,
    /// Rules patch; `None` leaves the rules unchanged.
    #[serde(default)]
    pub options: Option<PitchSourceOptions>,
    /// `Some(indices)`: only these notes take part in the derivation; the rest are muted.
    #[serde(default)]
    pub keep_indices: Option<Vec<usize>>,
    /// Content-hash CAS: reject if the content changed since the menu opened, so stale
    /// indices never mute the wrong notes.
    #[serde(default)]
    pub expected_content_hash: Option<String>,
}

/// Content handed to the kernel together with the create command on an empty editor's
/// **first write**, so creating the clip and writing the first note is one undo record.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MidiTakeInit {
    pub notes: Vec<MidiNoteEvent>,
    pub expression: Vec<MidiExpressionEvent>,
}

/// Where the baked clip is placed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum BakeTarget {
    SameTrack,
    NewTrackAbove,
    #[default]
    NewTrackBelow,
}

/// Request to **bake** a pitch source into a standalone clip (to freeze a derived line, e.g.
/// as a static reference on another track). Not the default path.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BakePitchSourceRequest {
    pub source_clip_id: String,
    #[serde(default)]
    pub take_id: Option<String>,
    #[serde(default)]
    pub target: BakeTarget,
    #[serde(default)]
    pub name: Option<String>,
    /// Content-hash CAS: reject if the source changed since the dialog opened.
    #[serde(default)]
    pub expected_content_hash: String,
}

/// Bake result.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BakePitchSourceOutcome {
    pub created_clip_ids: Vec<String>,
    pub created_track_ids: Vec<String>,
    pub note_count: usize,
}

/// Result of "take pitch from a MIDI clip". Carries the written note count back so the
/// frontend does not recount.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachPitchSourceOutcome {
    pub note_count: usize,
    pub source_name: String,
}

/// One "take pitch from a MIDI clip" request (standalone app's timeline clip menu).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AttachPitchSourceRequest {
    /// Target clip (vocal); its active take receives the notes.
    pub clip_id: String,
    /// Source clip (MIDI).
    pub source_clip_id: String,
    /// Which take of the source clip; empty = active take.
    pub take_id: Option<String>,
    /// Reference rules; `None` = defaults (all channels / highest note).
    pub options: Option<PitchSourceOptions>,
}

/// Full MIDI snapshot for editor loading. The regular timeline payload carries only the note
/// array (for drawing blocks), not expression / tempo map, so the editor reads this on demand.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MidiTakeSnapshot {
    pub clip_id: String,
    pub take_id: String,
    /// Pitch-source state (switch + rules): a derivation rule, **not** content (I20).
    pub pitch_source: PitchSourceState,
    /// The already-flattened derived line. The kernel computes it once
    /// ([`MidiTakeData::flatten_with`] is the only implementation) so the roll, the settings
    /// dialog and the timeline share one result instead of a second flatten algorithm (I20).
    pub pitch_source_notes: Vec<MidiNoteEvent>,
    pub content_hash: String,
    /// Whether controller events can be written back losslessly (standalone app: always
    /// `Full`; the plugin decides by content).
    pub expression_round_trip: ExpressionRoundTrip,
    pub data: MidiTakeData,
}

impl TimelineState {
    /// Locates a take's MIDI content (read-only). Empty `take_id` means the active take.
    fn midi_take_content(
        &self,
        clip_id: &str,
        take_id: Option<&str>,
    ) -> Result<&MidiTakeData, String> {
        let clip = self
            .clips
            .iter()
            .find(|clip| clip.id == clip_id)
            .ok_or_else(|| format!("clip_not_found: {clip_id}"))?;
        let take = match take_id.filter(|id| !id.is_empty()) {
            Some(id) => clip
                .takes
                .iter()
                .find(|take| take.id == id)
                .ok_or_else(|| format!("take_not_found: {id}"))?,
            None => clip
                .takes
                .get(clip.active_take_index())
                .ok_or_else(|| "take_not_found".to_string())?,
        };
        take.midi_take
            .as_ref()
            .ok_or_else(|| "not_a_midi_take".to_string())
    }

    /// Checks whether a pitch-source change **would succeed**, changing no state. The
    /// criteria must stay identical to [`Self::set_midi_pitch_source`] (see docs).
    pub fn validate_midi_pitch_source(
        &self,
        clip_id: &str,
        take_id: Option<&str>,
        update: &crate::state::PitchSourceUpdate,
    ) -> Result<(), String> {
        let data = self.midi_take_content(clip_id, take_id)?;
        if let Some(expected) = update
            .expected_content_hash
            .as_deref()
            .filter(|hash| !hash.is_empty())
        {
            if data.content_hash != expected {
                return Err(ErrorCode::MidiPitchSourceStale.code().into());
            }
        }
        if let Some(keep) = update.keep_indices.as_deref() {
            if keep.iter().any(|index| *index >= data.notes.len()) {
                return Err(ErrorCode::MidiPitchSourceInvalidIndex.code().into());
            }
        }
        Ok(())
    }

    /// Checks whether baking a pitch source would succeed, changing no state. Mirrors
    /// [`Self::bake_midi_pitch_source`]: source missing / stale content hash / empty derived
    /// line; all run before `checkpoint_timeline`.
    pub fn validate_bake_midi_pitch_source(
        &self,
        request: &BakePitchSourceRequest,
    ) -> Result<(), String> {
        let data = self.midi_take_content(&request.source_clip_id, request.take_id.as_deref())?;
        if !data.pitch_source.enabled {
            return Err(ErrorCode::MidiPitchSourceMissing.code().to_string());
        }
        let options = data.pitch_source.options;
        if !request.expected_content_hash.is_empty()
            && data.content_hash != request.expected_content_hash
        {
            return Err(ErrorCode::MidiPitchSourceStale.code().into());
        }
        if data.flatten_with(options).is_empty() {
            return Err(ErrorCode::MidiPitchSourceEmpty.code().into());
        }
        Ok(())
    }

    /// Checks whether "take pitch from a MIDI clip" would succeed, changing no state. The
    /// preconditions (target exists, source exists, source take is MIDI) run before
    /// `checkpoint_timeline` and must match [`Self::attach_midi_pitch_source`]. The target
    /// need not have a MIDI take yet; that is the entry's purpose.
    pub fn validate_attach_midi_pitch_source(
        &self,
        request: &AttachPitchSourceRequest,
    ) -> Result<(), String> {
        if request.clip_id == request.source_clip_id {
            return Err(ErrorCode::MidiPitchReferenceSelf.code().into());
        }
        self.midi_take_content(&request.source_clip_id, request.take_id.as_deref())?;
        let target = self
            .clips
            .iter()
            .find(|clip| clip.id == request.clip_id)
            .ok_or_else(|| format!("clip_not_found: {}", request.clip_id))?;
        if target.takes.get(target.active_take_index()).is_none() {
            return Err(ErrorCode::TakeNotFound.code().into());
        }
        Ok(())
    }

    /// Reads a clip/take's full MIDI content. Empty `take_id` means the active take.
    pub fn midi_take_snapshot(
        &self,
        clip_id: &str,
        take_id: Option<&str>,
    ) -> Result<MidiTakeSnapshot, String> {
        let clip = self
            .clips
            .iter()
            .find(|clip| clip.id == clip_id)
            .ok_or_else(|| format!("clip_not_found: {clip_id}"))?;
        let take = match take_id.filter(|id| !id.is_empty()) {
            Some(id) => clip
                .takes
                .iter()
                .find(|take| take.id == id)
                .ok_or_else(|| format!("take_not_found: {id}"))?,
            None => clip
                .takes
                .get(clip.active_take_index())
                .ok_or_else(|| "take_not_found".to_string())?,
        };
        let data = take
            .midi_take
            .as_ref()
            .ok_or_else(|| "not_a_midi_take".to_string())?
            .clone();
        let mut data = data;
        // content_hash is empty after project load (not persisted); the editor needs a stable
        // CAS baseline, so compute it only when there is no host hash.
        if data.content_hash.is_empty() {
            data.refresh_hash();
        }
        let pitch_source = data.pitch_source;
        let pitch_source_notes = data.pitch_source_notes().unwrap_or_default();
        Ok(MidiTakeSnapshot {
            clip_id: clip.id.clone(),
            take_id: take.id.clone(),
            pitch_source,
            pitch_source_notes,
            content_hash: data.content_hash.clone(),
            // The standalone app writes back via `apply_patch`; sys_ex / meta are preserved.
            expression_round_trip: ExpressionRoundTrip::Full,
            data,
        })
    }

    /// Applies an edit patch and writes back the authoritative take and active projection.
    /// Returns the full new data (with new hash); the caller handles the undo checkpoint and
    /// payload refresh.
    pub fn edit_midi_take(
        &mut self,
        clip_id: &str,
        take_id: Option<&str>,
        patch: MidiEditPatch,
    ) -> Result<MidiTakeData, String> {
        let clip = self
            .clips
            .iter_mut()
            .find(|clip| clip.id == clip_id)
            .ok_or_else(|| format!("clip_not_found: {clip_id}"))?;
        let is_active = {
            let active = clip.active_take_index();
            match take_id.filter(|id| !id.is_empty()) {
                Some(id) => clip
                    .takes
                    .iter()
                    .position(|take| take.id == id)
                    .map(|index| (index, index == active))
                    .ok_or_else(|| format!("take_not_found: {id}"))?,
                None => (active, true),
            }
        };
        let (take_index, is_active) = is_active;
        let take = clip
            .takes
            .get_mut(take_index)
            .ok_or_else(|| "take_not_found".to_string())?;
        let current = take
            .midi_take
            .as_ref()
            .ok_or_else(|| "not_a_midi_take".to_string())?
            .clone();
        let next = apply_patch(&current, &patch)?;
        take.set_midi_take(next.clone());
        if is_active {
            let take = take.clone();
            take.apply_to_clip(clip);
        }
        Ok(next)
    }

    /// Creates an empty MIDI clip and returns its id. Empty content is still a MIDI take:
    /// the given `length_sec` is kept. `pitch_source = Some(..)` makes it a pitch source from
    /// the start (preview off by default).
    pub fn create_midi_clip(
        &mut self,
        track_id: Option<String>,
        start_sec: f64,
        length_sec: f64,
        name: String,
        pitch_source: Option<PitchSourceOptions>,
        init: Option<MidiTakeInit>,
        policy: ClipPolicy,
    ) -> Result<String, String> {
        if !start_sec.is_finite() || start_sec < 0.0 {
            return Err(ErrorCode::InvalidStartSec.code().into());
        }
        if !length_sec.is_finite() || length_sec <= 0.0 {
            return Err(ErrorCode::InvalidLengthSec.code().into());
        }
        let length = length_sec.clamp(0.01, 86_400.0);
        let init = init.unwrap_or_default();
        let mut data = MidiTakeData::new_midi_take(init.notes, length, name.clone());
        // Normalize again after filling expression: `new_midi_take` only tidied the notes.
        // `normalize()` also recomputes `length_sec` as max(explicit, last note end), so a
        // note drawn past the draft length grows the clip instead of being cut.
        data.expression = init.expression;
        data.normalize();
        // `Some` = created as a source: enabled with those rules.
        data.pitch_source = match pitch_source {
            Some(options) => PitchSourceState::enabled_with(options),
            None => PitchSourceState::default(),
        };
        data.preview.enabled = !data.pitch_source.enabled;
        data.refresh_hash();
        let clip_id = self.add_clip(
            track_id,
            Some(if name.trim().is_empty() {
                "MIDI".to_string()
            } else {
                name
            }),
            Some(start_sec),
            Some(length),
            None,
            policy,
        );
        if let Some(clip) = self.clips.iter_mut().find(|clip| clip.id == clip_id) {
            clip.set_midi_take(data);
            clip.color = if pitch_source.is_some() {
                "cyan".to_string()
            } else {
                "blue".to_string()
            };
            clip.source_path = None;
            clip.source_path_relative = None;
            clip.pitch_range = None;
        }
        self.selected_clip_id = Some(clip_id.clone());
        Ok(clip_id)
    }

    /// A track's position among its **siblings** (the `index` semantics of `add_track`).
    fn sibling_index_of(&self, track_id: &str) -> Option<(usize, Option<String>)> {
        let track = self.tracks.iter().find(|track| track.id == track_id)?;
        let mut siblings: Vec<&Track> = self
            .tracks
            .iter()
            .filter(|other| other.parent_id == track.parent_id)
            .collect();
        siblings.sort_by_key(|other| other.order);
        let position = siblings.iter().position(|other| other.id == track_id)?;
        Some((position, track.parent_id.clone()))
    }

    /// Bakes a pitch source into a standalone clip. The new clip holds the current derived
    /// line and is itself a source with the same rules, so both reference lines coincide.
    /// Window fields are copied verbatim: re-laying notes in the project domain would drift
    /// on clips with rate != 1 or reversed.
    pub fn bake_midi_pitch_source(
        &mut self,
        request: &BakePitchSourceRequest,
        fallback_name: &str,
        policy: ClipPolicy,
    ) -> Result<BakePitchSourceOutcome, String> {
        let source_index = self
            .clips
            .iter()
            .position(|clip| clip.id == request.source_clip_id)
            .ok_or_else(|| format!("clip_not_found: {}", request.source_clip_id))?;
        let source = self.clips[source_index].clone();
        let take_index = match request.take_id.as_deref().filter(|id| !id.is_empty()) {
            Some(id) => source
                .takes
                .iter()
                .position(|take| take.id == id)
                .ok_or_else(|| format!("take_not_found: {id}"))?,
            None => source.active_take_index(),
        };
        let source_take = source
            .takes
            .get(take_index)
            .ok_or_else(|| "take_not_found".to_string())?;
        let data = source_take
            .midi_take
            .as_ref()
            .ok_or_else(|| "not_a_midi_take".to_string())?
            .clone();
        if !data.pitch_source.enabled {
            return Err(ErrorCode::MidiPitchSourceMissing.code().to_string());
        }
        let options = data.pitch_source.options;
        if !request.expected_content_hash.is_empty()
            && data.content_hash != request.expected_content_hash
        {
            return Err(ErrorCode::MidiPitchSourceStale.code().into());
        }
        let notes = data.flatten_with(options);
        if notes.is_empty() {
            return Err(ErrorCode::MidiPitchSourceEmpty.code().into());
        }
        let name = request
            .name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                if source.name.trim().is_empty() {
                    fallback_name.to_string()
                } else {
                    format!("{} · {}", source.name, fallback_name)
                }
            });

        let mut created_track_ids: Vec<String> = Vec::new();
        let track_id = match request.target {
            BakeTarget::SameTrack => source.track_id.clone(),
            BakeTarget::NewTrackAbove | BakeTarget::NewTrackBelow => {
                let above = matches!(request.target, BakeTarget::NewTrackAbove);
                let (position, parent) =
                    self.sibling_index_of(&source.track_id).unwrap_or((0, None));
                let index = if above { position } else { position + 1 };
                let id = self.add_track(Some(name.clone()), parent, Some(index));
                created_track_ids.push(id.clone());
                id
            }
        };

        let clip_id = self.add_clip(
            Some(track_id),
            Some(name.clone()),
            Some(source.start_sec),
            Some(source.length_sec),
            None,
            policy,
        );
        let mut next = MidiTakeData::new_midi_take(notes.clone(), source.length_sec, name);
        next.pitch_source = PitchSourceState::enabled_with(options);
        next.preview.enabled = false;
        next.source_bpm = data.source_bpm;
        next.ticks_per_beat = data.ticks_per_beat;
        next.refresh_hash();
        if let Some(clip) = self.clips.iter_mut().find(|clip| clip.id == clip_id) {
            clip.color = "cyan".to_string();
            // Order matters: `set_midi_take` runs `take.apply_to_clip`, which writes the take's
            // own window fields back to the clip (zeroing windows set earlier). Install the
            // content first, then overwrite the windows.
            clip.set_midi_take(next);
            clip.source_start_sec = source.source_start_sec;
            clip.source_end_sec = source.source_end_sec;
            clip.playback_rate = source.playback_rate;
            clip.clip_playback_rate = source.clip_playback_rate;
            clip.reversed = source.reversed;
            clip.loop_enabled = source.loop_enabled;
            clip.loop_period_sec = source.loop_period_sec;
            clip.snap_offset_sec = source.snap_offset_sec;
        }
        self.selected_clip_id = Some(clip_id.clone());
        Ok(BakePitchSourceOutcome {
            created_clip_ids: vec![clip_id],
            created_track_ids,
            note_count: notes.len(),
        })
    }
}

#[cfg(test)]
mod tests;
/// The **complete request** to set a pitch source. The frontend sends only this shape
/// (clipId / takeId / update / keepIndices / expectedContentHash), shared by the standalone
/// app and the plugin, which avoids "frontend sends update, backend reads pitchSource"
/// no-ops that return ok:true.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MidiPitchSourceRequest {
    pub clip_id: String,
    pub take_id: Option<String>,
    pub update: PitchSourceUpdate,
    pub keep_indices: Option<Vec<usize>>,
    pub expected_content_hash: Option<String>,
}

impl MidiPitchSourceRequest {
    /// Top-level keepIndices / expectedContentHash override the same fields inside `update`.
    pub fn into_update(self) -> PitchSourceUpdate {
        let mut update = self.update;
        if self.keep_indices.is_some() {
            update.keep_indices = self.keep_indices;
        }
        if self.expected_content_hash.is_some() {
            update.expected_content_hash = self.expected_content_hash;
        }
        update
    }
}
