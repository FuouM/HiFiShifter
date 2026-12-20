use super::super::midi_time::HostMidiTimeMap;
use super::{apply_event_table, encode_events, MidiApi, MidiTakeData};
use hifishifter_kernel::midi_import::MidiNoteEvent;
use std::cell::RefCell;
use std::ffi::{c_char, c_void};

/// 假宿主是一条 480 PPQ / 120 BPM 的 take：每秒源时间 `PPQ × BPM / 60` 个 tick。
///
/// 【为什么用公式】那个值正是此前被误当协议常量的数；写成公式之后，
/// "这个目录里不得再出现那个字面量"这条门禁才能真的按字符串扫。
const PPQ: f64 = 480.0;
const BPM: f64 = 120.0;

fn ticks_per_sec() -> f64 {
    PPQ * BPM / 60.0
}

thread_local! {
    /// 假宿主收到的最后一帧事件表。长度 0 = 写入被拒。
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

/// 假 `MIDI_SetAllEvts`：**拒绝 0 字节**。
///
/// 【为什么必须让假宿主也拒绝】真实宿主对空 buffer 的处置正是这次缺陷的起点
/// （`test.3`：0 个音符 + 一条 all-notes-off，随后 take 失去 MIDI 身份）。
/// 假宿主若"接受一切"，"空内容写 all-notes-off"这条契约就没有判据。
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

/// 解出 `(绝对 tick, 消息)` 表；事件表格式见 `encode_events`。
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

/// **E1**：空内容先写 0 字节；宿主拒绝时才退回 12 字节兜底。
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

/// **E2 的前半**：空内容写回之后，假宿主仍然认这条 take 是 MIDI take。
#[test]
fn an_empty_take_passes_the_write_and_keeps_its_identity() {
    let data = MidiTakeData::new_midi_take(Vec::new(), 4.0, "x".into());
    let map = HostMidiTimeMap::for_new_item(0.0);
    let events = encode_events(&data, &map, &api(), std::ptr::null_mut(), &|| true).unwrap();
    let outcome = apply_event_table(&api(), std::ptr::null_mut(), &events, &|| true).unwrap();
    assert!(outcome.used_empty_fallback);
    assert_eq!(WRITTEN.with(|cell| cell.borrow().len()), 12);
}

/// **E2 的后半**：写成功但 take 失去 MIDI 身份时，返回**可分类**的错误。
///
/// 【为什么不能拍成 unknown】前端按这个字符串选文案（`midi_fail_empty_write`）；
/// 一句"MIDI 编辑失败"让用户无法判断该重试还是该重开工程。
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

/// 空表是合法内容；mute 是 flags，不是删除。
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

/// 假宿主也会拒绝 0 字节：空内容走兜底，而不是把失败推给用户。
#[test]
fn the_fake_host_rejects_an_empty_write() {
    let outcome = apply_event_table(&api(), std::ptr::null_mut(), &[], &|| true).unwrap();
    assert!(outcome.used_empty_fallback);
    assert_eq!(WRITTEN.with(|cell| cell.borrow().len()), 12);
}

/// 音符按**源域**时间落到 take 自己的 tick 上。
///
/// 【回归】旧实现把 `MIDI_PPQFromProjTime` 的结果再乘一个常量，于是 0.25 秒
/// 的音符落到 240 秒的位置（`test.2`：240 tick → 230,400 tick）。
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
