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

/// 清单里的一条轨道（真实夹具：几何 / GUID 都由假宿主给）。
fn track_from_host() -> (Arc<NativeHost>, UiTrack) {
    let fixture = MockHost::new();
    fixture.enable_writer();
    fixture.enable_media();
    fixture.inventory_enabled.set(true);
    let host = Arc::new(fixture.client());
    let track = host.ui_track(&|| true).expect("track");
    (host, track)
}

/// 空 take 也是 MIDI：`midi` 有快照、0 个音符，必须成为 target。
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

/// 音频 item 不是 target：宿主没报 MIDI 时它必须**消失**，而不是变成一个空 MIDI 块。
#[test]
fn an_audio_item_is_not_a_target() {
    let (_host, track) = track_from_host();
    assert!(targets_for_tracks(&[track], true).is_empty());
}

/// 多条 take 时取 active 那一条：否则编辑会写进用户没在看的 take。
#[test]
fn the_active_take_is_the_target() {
    let fixture = MockHost::new();
    fixture.enable_writer();
    fixture.enable_media();
    fixture.enable_takes(1);
    let host = Arc::new(fixture.client());
    let mut track = host.ui_track(&|| true).expect("track");
    // 每条 take 的音符各不相同：选错了 take，读回来的音高就不是 active 那条的。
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

/// 刷新一次真实（假宿主）清单：没有 MIDI API 时工作区为空。
#[test]
fn refreshing_without_midi_api_keeps_an_empty_workspace() {
    let (host, _track) = track_from_host();
    let mut workspace = HostMidiWorkspace::default();
    workspace.refresh(&host, &|| true, &[]).expect("refresh");
    assert_eq!(workspace.targets().count(), 0);
    assert!(workspace.targets_map().is_empty());
}
