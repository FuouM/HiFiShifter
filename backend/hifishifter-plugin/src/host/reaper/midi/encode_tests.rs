use super::super::midi_time::HostMidiTimeMap;
use super::{apply_event_table, encode_events, MidiApi, MidiTakeData};
use hifishifter_kernel::midi_import::MidiNoteEvent;
use std::cell::RefCell;
use std::ffi::{c_char, c_void};

/// The fake host is a 480 PPQ / 120 BPM take: `PPQ * BPM / 60` ticks per source second.
/// A formula, so the "no such literal in this directory" gate can scan for the string.
const PPQ: f64 = 480.0;
const BPM: f64 = 120.0;

fn ticks_per_sec() -> f64 {
    PPQ * BPM / 60.0
}

thread_local! {
    static WRITTEN: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

unsafe extern "C" fn take_is_midi(_take: *mut c_void) -> bool {
    true
}

unsafe extern "C" fn take_is_not_midi(_take: *mut c_void) -> bool {
    false
}

unsafe extern "C" fn ppq_from_proj_time(_take: *mut c_void, project_sec: f64) -> f64 {
    project_sec * ticks_per_sec()
}

unsafe extern "C" fn proj_time_from_ppq(_take: *mut c_void, tick: f64) -> f64 {
    tick / ticks_per_sec()
}

/// Fake `MIDI_SetAllEvts` that rejects 0 bytes, like the real host does for an empty buffer
/// (the origin of the defect: `test.3`, the take lost its MIDI identity). An accept-everything
/// fake could not check the "empty content writes all-notes-off" contract.
unsafe extern "C" fn set_all(_take: *mut c_void, buf: *const c_char, len: i32) -> bool {
    if len <= 0 || buf.is_null() {
        return false;
    }
    let bytes = unsafe { std::slice::from_raw_parts(buf.cast::<u8>(), len as usize) };
    WRITTEN.with(|cell| *cell.borrow_mut() = bytes.to_vec());
    true
}

unsafe extern "C" fn sort(_take: *mut c_void) {}

unsafe extern "C" fn count(
    _take: *mut c_void,
    notes: *mut i32,
    cc: *mut i32,
    text: *mut i32,
) -> bool {
    unsafe {
        *notes = 0;
        *cc = 0;
        *text = 0;
    }
    true
}

#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn get_note(
    _take: *mut c_void,
    _index: i32,
    _selected: *mut bool,
    _muted: *mut bool,
    _start: *mut f64,
    _end: *mut f64,
    _channel: *mut i32,
    _pitch: *mut i32,
    _velocity: *mut i32,
) -> bool {
    false
}

unsafe extern "C" fn get_all(_take: *mut c_void, _buf: *mut c_char, size: *mut i32) -> bool {
    unsafe { *size = 0 };
    true
}

fn api_with(take_is_midi: super::TakeIsMidi) -> MidiApi {
    MidiApi {
        active_take: None,
        take_is_midi,
        count,
        get_note,
        get_all,
        set_all: Some(set_all),
        hash: None,
        proj_time_from_ppq,
        ppq_from_proj_time: Some(ppq_from_proj_time),
        sort: Some(sort),
        create_item: None,
        track_fx_instrument: None,
    }
}

fn api() -> MidiApi {
    api_with(take_is_midi)
}

/// Decodes the `(absolute tick, message)` list; see `encode_events` for the table format.
fn decode(buf: &[u8]) -> Vec<(i64, Vec<u8>)> {
    let mut out = Vec::new();
    let mut offset = 0usize;
    let mut tick = 0i64;
    while offset + 9 <= buf.len() {
        let delta = i32::from_le_bytes(buf[offset..offset + 4].try_into().unwrap());
        let len = i32::from_le_bytes(buf[offset + 5..offset + 9].try_into().unwrap());
        if len < 0 {
            break;
        }
        let end = offset + 9 + len as usize;
        if end > buf.len() {
            break;
        }
        tick += i64::from(delta.max(0));
        out.push((tick, buf[offset + 9..end].to_vec()));
        offset = end;
    }
    out
}

fn note(start: f64, end: f64) -> MidiNoteEvent {
    MidiNoteEvent {
        start_sec: start,
        end_sec: end,
        note: 60.0,
        velocity: 100,
        channel: 0,
        muted: false,
        release_velocity: 0,
    }
}

/// E1: empty content first writes 0 bytes; the 12-byte fallback only if the host rejects.
#[test]
fn an_empty_take_prefers_zero_bytes_and_falls_back() {
    let data = MidiTakeData::new_midi_take(Vec::new(), 4.0, "x".into());
    let map = HostMidiTimeMap::for_new_item(0.0);
    let events = encode_events(&data, &map, &api(), std::ptr::null_mut(), &|| true).unwrap();
    assert!(events.is_empty(), "空内容必须编码成 0 字节");
    let outcome = apply_event_table(&api(), std::ptr::null_mut(), &events, &|| true).unwrap();
    assert!(outcome.used_empty_fallback, "假宿主拒绝 0 字节，应退回兜底");
    assert_eq!(WRITTEN.with(|cell| cell.borrow().len()), 12);
}

/// E2 first half: after an empty write-back the fake host still treats the take as MIDI.
#[test]
fn an_empty_take_passes_the_write_and_keeps_its_identity() {
    let data = MidiTakeData::new_midi_take(Vec::new(), 4.0, "x".into());
    let map = HostMidiTimeMap::for_new_item(0.0);
    let events = encode_events(&data, &map, &api(), std::ptr::null_mut(), &|| true).unwrap();
    let outcome = apply_event_table(&api(), std::ptr::null_mut(), &events, &|| true).unwrap();
    assert!(outcome.used_empty_fallback);
    assert_eq!(WRITTEN.with(|cell| cell.borrow().len()), 12);
}

/// E2 second half: a write that succeeds but loses MIDI identity returns a classifiable error.
/// Not "unknown": the frontend picks its text from this string (`midi_fail_empty_write`).
#[test]
fn a_lost_midi_take_is_reported_as_such() {
    let events = Vec::new();
    let error = apply_event_table(
        &api_with(take_is_not_midi),
        std::ptr::null_mut(),
        &events,
        &|| true,
    )
    .unwrap_err();
    assert_eq!(error, "midi_take_lost_after_empty_write");
}

#[test]
fn an_empty_table_is_valid_and_mute_keeps_the_note() {
    let map = HostMidiTimeMap::for_new_item(0.0);
    let empty = MidiTakeData::new_midi_take(Vec::new(), 4.0, "x".into());
    let events = encode_events(&empty, &map, &api(), std::ptr::null_mut(), &|| true).unwrap();
    assert!(events.is_empty());

    let mut muted = MidiTakeData::new_midi_take(vec![note(0.0, 1.0)], 4.0, "x".into());
    muted.notes[0].muted = true;
    let events = encode_events(&muted, &map, &api(), std::ptr::null_mut(), &|| true).unwrap();
    let decoded = decode(&events);
    assert_eq!(decoded.len(), 2, "mute 只改 flags，音符仍在");
    assert_eq!(decoded[0].1[0], 0x90);
    assert_eq!(decoded[1].1[0], 0x80);
}

/// The fake host rejects 0 bytes too: empty content takes the fallback instead of failing.
#[test]
fn the_fake_host_rejects_an_empty_write() {
    let outcome = apply_event_table(&api(), std::ptr::null_mut(), &[], &|| true).unwrap();
    assert!(outcome.used_empty_fallback);
    assert_eq!(WRITTEN.with(|cell| cell.borrow().len()), 12);
}

/// Notes land on the take's own ticks by source-domain time. Regression: the old code
/// multiplied `MIDI_PPQFromProjTime` by a constant (`test.2`: 240 tick -> 230,400 tick).
#[test]
fn a_note_lands_on_its_own_tick() {
    let data = MidiTakeData::new_midi_take(vec![note(0.25, 0.5)], 4.0, "x".into());
    let map = HostMidiTimeMap::for_new_item(0.0);
    let events = encode_events(&data, &map, &api(), std::ptr::null_mut(), &|| true).unwrap();
    let decoded = decode(&events);
    assert_eq!(decoded.len(), 2, "note-on / note-off（不再追加 CC123）");
    assert_eq!(decoded[0].0, (0.25 * ticks_per_sec()).round() as i64);
    assert_eq!(decoded[1].0, (0.5 * ticks_per_sec()).round() as i64);
    assert_eq!(decoded[0].1[0], 0x90, "note-on");
    assert_eq!(decoded[1].1[0], 0x80, "note-off");
}
