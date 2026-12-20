//! Host MIDI workspace for non-ARA shapes: collects the MIDI takes of the UI inventory into a
//! stable target table keyed by host GUID (no name or position guessing).

use super::midi_target_registry::clip_id_for_item;
use super::reaper::MidiTakeSnapshot;
use super::{HostClipTarget, HostTrackTarget, NativeHost, UiItem, UiTake, UiTrack};
use hifishifter_kernel::midi_take::MidiTakeData;
use std::collections::BTreeMap;
use std::sync::Arc;

/// One editable host MIDI target.
#[derive(Clone)]
pub(crate) struct HostMidiTarget {
    pub clip_id: String,
    pub track_guid: String,
    pub item_name: String,
    pub take_name: String,
    pub start_sec: f64,
    pub length_sec: f64,
    pub playback_rate: f64,
    pub reversed: bool,
    pub writable: bool,
    pub item: UiItem,
    pub target: HostClipTarget,
    pub snapshot: Option<Arc<MidiTakeSnapshot>>,
}

impl HostMidiTarget {
    pub(crate) fn data(&self) -> Option<&MidiTakeData> {
        self.snapshot.as_ref().map(|snapshot| &snapshot.data)
    }
}

/// The non-ARA host MIDI workspace.
#[derive(Default)]
pub(crate) struct HostMidiWorkspace {
    tracks: Vec<UiTrack>,
    targets: BTreeMap<String, HostMidiTarget>,
}

impl HostMidiWorkspace {
    pub(crate) fn tracks(&self) -> &[UiTrack] {
        &self.tracks
    }

    pub(crate) fn targets(&self) -> impl Iterator<Item = &HostMidiTarget> {
        self.targets.values()
    }

    /// The target table itself (input of `midi_target_registry::resolve`).
    pub(crate) fn targets_map(&self) -> &BTreeMap<String, HostMidiTarget> {
        &self.targets
    }

    /// Track write target (for new MIDI items); `bare_track_id` is the host identity, no namespace.
    pub(crate) fn track_target(&self, bare_track_id: &str) -> Option<HostTrackTarget> {
        self.tracks
            .iter()
            .find(|track| track.id == bare_track_id)
            .map(|track| track.target.clone())
    }

    pub(crate) fn refresh(
        &mut self,
        host: &Arc<NativeHost>,
        authorized: &impl Fn() -> bool,
        adopted: &[String],
    ) -> Result<(), String> {
        // Rebuilt **entirely** every round: diffing a cache would miss changes such as "user
        // edited notes in the host" the moment a compared field is forgotten.
        let tracks = host.ui_scope(authorized, adopted)?;
        let tracks = tracks.tracks;
        self.targets = targets_for_tracks(&tracks, host.can_write_midi());
        self.tracks = tracks;
        Ok(())
    }
}

/// Inventory -> target table. A free function: it holds all the judgement (which takes are MIDI,
/// identity, names), so tests can feed a ready `UiTrack` without a real MIDI host.
fn targets_for_tracks(tracks: &[UiTrack], writable: bool) -> BTreeMap<String, HostMidiTarget> {
    let mut targets = BTreeMap::new();
    for track in tracks {
        for item in &track.items {
            let Some(take) = active_or_first_take(&item.takes) else {
                continue;
            };
            // "The host says this is MIDI": an empty take's `midi` is `Some` too; `None` for both
            // means "not MIDI".
            if take.midi.is_none() && !take.midi_is_midi {
                continue;
            }
            let clip_id = clip_id_for_item(&item.geometry.item_id);
            targets.insert(
                clip_id.clone(),
                HostMidiTarget {
                    clip_id,
                    track_guid: track.guid.clone(),
                    item_name: item.name.clone(),
                    take_name: take.name.clone(),
                    start_sec: item.geometry.start_sec,
                    length_sec: item.geometry.duration_sec,
                    playback_rate: item.geometry.play_rate_signed,
                    reversed: take.reversed,
                    writable,
                    item: item.clone(),
                    target: item.target.clone(),
                    snapshot: take.midi.clone(),
                },
            );
        }
    }
    targets
}

/// The take this instance edits on an item: prefers the active one; with no active take reported
/// (the user switched during enumeration) fall back to the first, better one extra than a
/// vanished item.
fn active_or_first_take(takes: &[UiTake]) -> Option<&UiTake> {
    takes
        .iter()
        .find(|take| take.active)
        .or_else(|| takes.first())
}

#[cfg(test)]
mod tests;
