use super::*;
use crate::host::reaper::MockHost;

fn midi_snapshot(notes: &[f64]) -> Arc<MidiTakeSnapshot> {
    let notes = notes
        .iter()
        .map(|pitch| hifishifter_kernel::midi_import::MidiNoteEvent {
            start_sec: 0.0,
            end_sec: 0.5,
            note: *pitch as f32,
            velocity: 100,
            channel: 0,
            muted: false,
            release_velocity: 0,
        })
        .collect();
    let mut data = MidiTakeData::new_midi_take(notes, 1.0, "take".into());
    data.refresh_hash();
    Arc::new(MidiTakeSnapshot {
        host_token: None,
        data,
        read_path: crate::host::reaper::MidiReadPath::EventTable,
    })
}

/// A track in the inventory (real fixture: geometry/GUID come from the fake host).
fn track_from_host() -> (Arc<NativeHost>, UiTrack) {
    let fixture = MockHost::new();
    fixture.enable_writer();
    fixture.enable_media();
    fixture.inventory_enabled.set(true);
    let host = Arc::new(fixture.client());
    let track = host.ui_track(&|| true).expect("track");
    (host, track)
}

/// An empty take is MIDI too: `midi` has a snapshot with 0 notes and must become a target.
#[test]
fn an_empty_midi_take_is_still_a_target() {
    let (_host, mut track) = track_from_host();
    let item_guid = track.items[0].geometry.item_id.clone();
    let take = &mut track.items[0].takes[0];
    take.midi_is_midi = true;
    take.midi = Some(midi_snapshot(&[]));

    let targets = targets_for_tracks(&[track], true);
    assert_eq!(targets.len(), 1);
    let target = targets.values().next().unwrap();
    assert_eq!(target.clip_id, clip_id_for_item(&item_guid));
    assert_eq!(target.data().map(|data| data.notes.len()), Some(0));
    assert!(target.writable);
}

/// An audio item is not a target: it must **vanish**, not become an empty MIDI block.
#[test]
fn an_audio_item_is_not_a_target() {
    let (_host, track) = track_from_host();
    assert!(targets_for_tracks(&[track], true).is_empty());
}

/// With several takes use the active one, or edits would land in a take the user is not viewing.
#[test]
fn the_active_take_is_the_target() {
    let fixture = MockHost::new();
    fixture.enable_writer();
    fixture.enable_media();
    fixture.enable_takes(1);
    let host = Arc::new(fixture.client());
    let mut track = host.ui_track(&|| true).expect("track");
    // Each take has different notes: picking the wrong take reads back the wrong pitch.
    for (index, take) in track.items[0].takes.iter_mut().enumerate() {
        take.midi_is_midi = true;
        take.midi = Some(midi_snapshot(&[60.0 + index as f64]));
    }
    let active_pitch = track.items[0]
        .takes
        .iter()
        .position(|take| take.active)
        .expect("active take") as f64
        + 60.0;

    let targets = targets_for_tracks(&[track], false);
    assert_eq!(targets.len(), 1);
    let data = targets.values().next().unwrap().data().expect("midi data");
    assert_eq!(data.notes.len(), 1);
    assert_eq!(data.notes[0].note, active_pitch as f32);
}

/// Refreshing a real (fake-host) inventory without a MIDI API gives an empty workspace.
#[test]
fn refreshing_without_midi_api_keeps_an_empty_workspace() {
    let (host, _track) = track_from_host();
    let mut workspace = HostMidiWorkspace::default();
    workspace.refresh(&host, &|| true, &[]).expect("refresh");
    assert_eq!(workspace.targets().count(), 0);
    assert!(workspace.targets_map().is_empty());
}
