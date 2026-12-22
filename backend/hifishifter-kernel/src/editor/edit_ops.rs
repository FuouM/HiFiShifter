//! Edit operations the standalone app and the plugin both perform, written once (P6).
//!
//! Each function is the pure state change. The callers keep only their effects: the app
//! checkpoints, publishes and reschedules analysis; the plugin validates against the host,
//! checkpoints, marks the document dirty, mirrors into `EditState` and writes back to the DAW.
//! Where the two sides deliberately behave differently around the shared change, the
//! difference is listed in [`INTENDED_DIFFERENCES`]; `tests/editor_parity.rs` checks that both
//! sides call these functions and that the list stays in step with them.
//!
//! Design notes: docs/backend/hifishifter-kernel/editor/edit_ops.md

use crate::error_code::ErrorCode;
use crate::midi_take::{MidiPreviewPatch, MidiPreviewTimbre, MidiTakeData};
use crate::state::{PitchAnalysisAlgo, PitchSourceUpdate, Track};

// ─── Track mix state ─────────────────────────────────────────────────────────

/// The mixer fields of a track that both sides edit (`set_track_state`). `None` = unchanged.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TrackMixPatch {
    pub muted: Option<bool>,
    pub solo: Option<bool>,
    pub volume: Option<f32>,
    pub compose_enabled: Option<bool>,
    pub pitch_analysis_algo: Option<PitchAnalysisAlgo>,
}

impl TrackMixPatch {
    /// Writes the supplied fields. `volume` is stored as given: range policy is the caller's
    /// (the app clamps with `gain::clamp_gain`, the plugin rejects out-of-range values).
    pub fn apply(&self, track: &mut Track) {
        if let Some(value) = self.muted {
            track.muted = value;
        }
        if let Some(value) = self.solo {
            track.solo = value;
        }
        if let Some(value) = self.volume {
            track.volume = value;
        }
        if let Some(value) = self.compose_enabled {
            track.compose_enabled = value;
        }
        if let Some(value) = &self.pitch_analysis_algo {
            track.pitch_analysis_algo = value.clone();
        }
    }

    /// The patch that makes a track's mix state equal `source`'s (history restore of the
    /// fields a timeline snapshot owns).
    pub fn from_track(source: &Track) -> Self {
        Self {
            muted: Some(source.muted),
            solo: Some(source.solo),
            volume: Some(source.volume),
            compose_enabled: Some(source.compose_enabled),
            pitch_analysis_algo: Some(source.pitch_analysis_algo.clone()),
        }
    }
}

// ─── MIDI pitch source ───────────────────────────────────────────────────────

/// Checks a pitch-source update against the take's content without changing it: the
/// content-hash CAS first, then the note indices.
pub fn check_pitch_source_update(
    data: &MidiTakeData,
    update: &PitchSourceUpdate,
) -> Result<(), ErrorCode> {
    if let Some(expected) = update
        .expected_content_hash
        .as_deref()
        .filter(|hash| !hash.is_empty())
    {
        if data.content_hash != expected {
            return Err(ErrorCode::MidiPitchSourceStale);
        }
    }
    if let Some(keep) = update.keep_indices.as_deref() {
        if keep.iter().any(|index| *index >= data.notes.len()) {
            return Err(ErrorCode::MidiPitchSourceInvalidIndex);
        }
    }
    Ok(())
}

/// Applies a pitch-source update (I20) to a take's content. Checks first, so nothing is
/// written on an error. Patch semantics: `enabled` flips only the switch and `options` only
/// the rules; `keep_indices` mutes every other note. The content hash is recomputed (muting
/// is content).
pub fn apply_pitch_source_update(
    data: &mut MidiTakeData,
    update: &PitchSourceUpdate,
) -> Result<(), ErrorCode> {
    check_pitch_source_update(data, update)?;
    if let Some(keep) = update.keep_indices.as_deref() {
        let wanted: std::collections::HashSet<usize> = keep.iter().copied().collect();
        for (index, note) in data.notes.iter_mut().enumerate() {
            note.muted = !wanted.contains(&index);
        }
    }
    if let Some(enabled) = update.enabled {
        data.pitch_source.enabled = enabled;
    }
    if let Some(options) = update.options {
        data.pitch_source.options = options;
    }
    data.refresh_hash();
    Ok(())
}

// ─── MIDI preview ────────────────────────────────────────────────────────────

/// Builds a preview patch from the wire values of `set_midi_preview`. Unknown timbre names and
/// non-finite gains are ignored (field unchanged); polyphony is clamped to 1..=64.
pub fn preview_patch_from_wire(
    enabled: bool,
    gain_db: Option<f32>,
    timbre: Option<&str>,
    polyphony: Option<u64>,
    channels: Option<u16>,
) -> MidiPreviewPatch {
    MidiPreviewPatch {
        enabled: Some(enabled),
        gain_db: gain_db.filter(|gain| gain.is_finite()),
        timbre: timbre.and_then(|value| match value {
            "triangle" => Some(MidiPreviewTimbre::Triangle),
            "saw" => Some(MidiPreviewTimbre::Saw),
            "soft_sine" => Some(MidiPreviewTimbre::SoftSine),
            _ => None,
        }),
        polyphony: polyphony.map(|value| value.clamp(1, 64) as u16),
        channels,
    }
}

// ─── Intended differences ────────────────────────────────────────────────────

/// One deliberate difference between the app and the plugin around a shared operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntendedDifference {
    /// IPC command name.
    pub command: &'static str,
    /// What the app does.
    pub app: &'static str,
    /// What the plugin does instead.
    pub plugin: &'static str,
}

/// Every known, deliberate app/plugin difference around the operations in this module. A
/// TypeScript backend chooses one column per row; anything not listed here must behave the
/// same on both sides.
pub const INTENDED_DIFFERENCES: &[IntendedDifference] = &[
    IntendedDifference {
        command: "set_track_state",
        app: "clamps volume with gain::clamp_gain; also accepts color and name",
        plugin: "rejects a non-finite or out-of-range volume; rejects color, name and other \
                 host-owned keys; rejects the Unknown and VocalShifterVslib algorithms",
    },
    IntendedDifference {
        command: "set_track_state",
        app: "an unknown track id is a silent no-op",
        plugin: "an unknown track id is an error",
    },
    IntendedDifference {
        command: "set_midi_pitch_source",
        app: "edits the take in the session timeline",
        plugin: "edits the host's current take content, normalizes it, writes it back to the \
                 host (when notes are muted) and then mirrors the result into the session",
    },
    IntendedDifference {
        command: "set_midi_preview",
        app: "resyncs the clip's flat projection from its takes",
        plugin: "marks the document dirty and stores the resulting settings in EditState",
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::midi_take::MidiPreviewSettings;

    fn take_with_notes(count: usize) -> MidiTakeData {
        let mut data = MidiTakeData::default();
        for index in 0..count {
            data.notes.push(crate::midi_import::MidiNoteEvent {
                start_sec: index as f64,
                end_sec: index as f64 + 0.5,
                note: 60.0 + index as f32,
                velocity: 100,
                channel: 0,
                muted: false,
                release_velocity: 0,
            });
        }
        data.refresh_hash();
        data
    }

    #[test]
    fn a_stale_hash_is_rejected_before_anything_changes() {
        let mut data = take_with_notes(2);
        let before = data.clone();
        let update = PitchSourceUpdate {
            enabled: Some(true),
            keep_indices: Some(vec![0]),
            expected_content_hash: Some("not-the-hash".into()),
            ..Default::default()
        };
        assert_eq!(
            apply_pitch_source_update(&mut data, &update),
            Err(ErrorCode::MidiPitchSourceStale)
        );
        assert_eq!(data, before);
    }

    #[test]
    fn an_out_of_range_index_is_rejected_before_anything_changes() {
        let mut data = take_with_notes(2);
        let before = data.clone();
        let update = PitchSourceUpdate {
            enabled: Some(true),
            keep_indices: Some(vec![0, 2]),
            ..Default::default()
        };
        assert_eq!(
            apply_pitch_source_update(&mut data, &update),
            Err(ErrorCode::MidiPitchSourceInvalidIndex)
        );
        assert_eq!(data, before);
    }

    #[test]
    fn keep_indices_mutes_the_other_notes_and_changes_the_hash() {
        let mut data = take_with_notes(3);
        let hash = data.content_hash.clone();
        let update = PitchSourceUpdate {
            enabled: Some(true),
            keep_indices: Some(vec![1]),
            expected_content_hash: Some(hash.clone()),
            ..Default::default()
        };
        apply_pitch_source_update(&mut data, &update).unwrap();
        let muted: Vec<bool> = data.notes.iter().map(|note| note.muted).collect();
        assert_eq!(muted, vec![true, false, true]);
        assert!(data.pitch_source.enabled);
        assert_ne!(data.content_hash, hash);
    }

    #[test]
    fn disabling_keeps_the_rules() {
        let mut data = take_with_notes(1);
        apply_pitch_source_update(
            &mut data,
            &PitchSourceUpdate {
                enabled: Some(true),
                ..Default::default()
            },
        )
        .unwrap();
        let options = data.pitch_source.options;
        apply_pitch_source_update(
            &mut data,
            &PitchSourceUpdate {
                enabled: Some(false),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(!data.pitch_source.enabled);
        assert_eq!(data.pitch_source.options, options);
    }

    #[test]
    fn the_preview_wire_values_are_parsed_once() {
        let patch = preview_patch_from_wire(true, Some(f32::NAN), Some("saw"), Some(500), Some(3));
        assert_eq!(patch.enabled, Some(true));
        assert_eq!(patch.gain_db, None);
        assert_eq!(patch.timbre, Some(MidiPreviewTimbre::Saw));
        assert_eq!(patch.polyphony, Some(64));
        assert_eq!(patch.channels, Some(3));
        let patch = preview_patch_from_wire(false, Some(-6.0), Some("organ"), Some(0), None);
        assert_eq!(patch.gain_db, Some(-6.0));
        assert_eq!(patch.timbre, None);
        assert_eq!(patch.polyphony, Some(1));
        let mut settings = MidiPreviewSettings::default();
        let timbre = settings.timbre;
        patch.apply(&mut settings);
        assert!(!settings.enabled);
        assert_eq!(settings.timbre, timbre);
    }

    #[test]
    fn a_track_mix_patch_writes_only_what_it_carries() {
        let mut timeline = crate::state::TimelineState::default();
        let id = timeline.add_track(None, None, None);
        let other = timeline.add_track(None, None, None);
        let mut track = timeline.tracks.iter().find(|t| t.id == id).unwrap().clone();
        let mut copy = timeline
            .tracks
            .iter()
            .find(|t| t.id == other)
            .unwrap()
            .clone();
        track.volume = 0.5;
        TrackMixPatch {
            solo: Some(true),
            ..Default::default()
        }
        .apply(&mut track);
        assert!(track.solo);
        assert!(!track.muted);
        assert_eq!(track.volume, 0.5);

        TrackMixPatch::from_track(&track).apply(&mut copy);
        assert_eq!(copy.id, other);
        assert_eq!(
            (copy.muted, copy.solo, copy.volume, copy.compose_enabled),
            (track.muted, track.solo, track.volume, track.compose_enabled)
        );
        assert_eq!(copy.pitch_analysis_algo, track.pitch_analysis_algo);
    }

    #[test]
    fn every_listed_difference_names_a_shared_command() {
        const SHARED: &[&str] = &[
            "set_track_state",
            "set_midi_pitch_source",
            "set_midi_preview",
        ];
        for difference in INTENDED_DIFFERENCES {
            assert!(SHARED.contains(&difference.command), "{difference:?}");
        }
    }
}
