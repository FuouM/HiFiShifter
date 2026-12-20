use super::{
    degrade_without_an_event_table, ensure_the_empty_table_is_trustworthy, read_all_events,
    DegradeWithoutTable, EventTableRead, MidiApi, MidiEventCounts, INITIAL_EVENT_TABLE_BYTES,
    MAX_EVENT_TABLE_BYTES,
};
use std::cell::RefCell;
use std::ffi::{c_char, c_void};

thread_local! {
    static TABLE: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    /// NULL queries received by the fake host (the old shape); must stay 0 (I708).
    static NULL_QUERIES: RefCell<usize> = const { RefCell::new(0) };
    /// The fake host claims "this much is needed" without storing that many bytes (cap test).
    static CLAIMED_SIZE: RefCell<Option<usize>> = const { RefCell::new(None) };
    static REJECT_ALL: RefCell<bool> = const { RefCell::new(false) };
}

fn reset(table: Vec<u8>) {
    TABLE.with(|cell| *cell.borrow_mut() = table);
    NULL_QUERIES.with(|cell| *cell.borrow_mut() = 0);
    CLAIMED_SIZE.with(|cell| *cell.borrow_mut() = None);
    REJECT_ALL.with(|cell| *cell.borrow_mut() = false);
}

fn null_queries() -> usize {
    NULL_QUERIES.with(|cell| *cell.borrow())
}

/// Fake `MIDI_GetAllEvts` with REAPER's real semantics: the query mode (`buf == NULL`) returns
/// false and writes the needed size to `*bufsz`; a too-small buffer does the same; otherwise it
/// copies and returns true.
unsafe extern "C" fn get_all(_take: *mut c_void, buf: *mut c_char, size: *mut i32) -> bool {
    if REJECT_ALL.with(|cell| *cell.borrow()) {
        return false;
    }
    let claimed = CLAIMED_SIZE.with(|cell| *cell.borrow());
    let needed = claimed.unwrap_or_else(|| TABLE.with(|cell| cell.borrow().len()));
    if buf.is_null() {
        NULL_QUERIES.with(|cell| *cell.borrow_mut() += 1);
        unsafe { *size = needed as i32 };
        return false;
    }
    let capacity = unsafe { *size }.max(0) as usize;
    if capacity < needed {
        unsafe { *size = needed as i32 };
        return false;
    }
    if claimed.is_none() {
        TABLE.with(|cell| {
            let table = cell.borrow();
            if !table.is_empty() {
                unsafe {
                    std::ptr::copy_nonoverlapping(table.as_ptr(), buf.cast::<u8>(), table.len());
                }
            }
        });
    }
    unsafe { *size = needed as i32 };
    true
}

unsafe extern "C" fn take_is_midi(_take: *mut c_void) -> bool {
    true
}

unsafe extern "C" fn count(
    _take: *mut c_void,
    notes: *mut i32,
    controllers: *mut i32,
    text: *mut i32,
) -> bool {
    unsafe {
        *notes = 0;
        *controllers = 0;
        *text = 0;
    }
    true
}

unsafe extern "C" fn proj_time_from_ppq(_take: *mut c_void, tick: f64) -> f64 {
    tick / 960.0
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

fn api() -> MidiApi {
    MidiApi {
        active_take: None,
        take_is_midi,
        count,
        get_note,
        get_all,
        set_all: None,
        hash: None,
        proj_time_from_ppq,
        ppq_from_proj_time: None,
        sort: None,
        create_item: None,
        track_fx_instrument: None,
    }
}

/// A 36-byte event table: note-on + note-off + one CC1. 36 is what ReaScript reads on a real
/// host (plan 0.2): each event = 4 delta + 1 flags + 4 length + message, 3 x 12 bytes.
fn three_event_table() -> Vec<u8> {
    let events: [(i32, [u8; 3]); 3] = [
        (0, [0x90, 60, 100]),
        (480, [0x80, 60, 0]),
        (0, [0xB0, 1, 64]),
    ];
    let mut table = Vec::with_capacity(36);
    for (delta, message) in events {
        table.extend_from_slice(&delta.to_le_bytes());
        table.push(0);
        table.extend_from_slice(&3i32.to_le_bytes());
        table.extend_from_slice(&message);
    }
    table
}

/// Regression E1: a take with notes must be read from the event table. In REAPER 7.85
/// `MIDI_GetAllEvts(take, NULL, &size)` always returns false, which the old code took as
/// "unreadable" and always fell back to `MIDI_GetNote` (empty controller lanes). Also asserts
/// that no NULL query happens.
#[test]
fn a_take_with_events_is_read_through_a_real_buffer() {
    reset(three_event_table());
    let outcome = read_all_events(&api(), std::ptr::null_mut(), &|| true).unwrap();
    match outcome {
        EventTableRead::Table(bytes) => {
            assert_eq!(bytes.len(), 36, "整表原样读出");
            // Controller events are in there too: the part the old code never read.
            assert!(bytes.windows(3).any(|window| window == [0xB0, 1, 64]));
        }
        EventTableRead::Rejected(reason) => panic!("不该被拒绝：{reason}"),
    }
    assert_eq!(null_queries(), 0, "读路径不得使用 NULL 查询（I708）");
}

/// Regression E2: an empty take is an empty table, not a failure (after deleting all notes the
/// plugin reported a read failure and the canvas stayed at the pre-delete state).
#[test]
fn an_empty_take_is_an_empty_table_not_a_failure() {
    reset(Vec::new());
    let outcome = read_all_events(&api(), std::ptr::null_mut(), &|| true).unwrap();
    match outcome {
        EventTableRead::Table(bytes) => assert!(bytes.is_empty(), "空是 0 字节"),
        EventTableRead::Rejected(reason) => panic!("空 take 不许被拒绝：{reason}"),
    }
}

/// A table larger than the first buffer: grow to the size the host reports and retry once.
#[test]
fn a_table_bigger_than_the_first_buffer_grows_once() {
    let size = INITIAL_EVENT_TABLE_BYTES + 4096;
    reset(vec![0u8; size]);
    let outcome = read_all_events(&api(), std::ptr::null_mut(), &|| true).unwrap();
    match outcome {
        EventTableRead::Table(bytes) => assert_eq!(bytes.len(), size),
        EventTableRead::Rejected(reason) => panic!("增长重试失败：{reason}"),
    }
}

#[test]
fn a_table_over_the_hard_limit_is_an_error() {
    reset(Vec::new());
    CLAIMED_SIZE.with(|cell| *cell.borrow_mut() = Some(MAX_EVENT_TABLE_BYTES + 1));
    let error = read_all_events(&api(), std::ptr::null_mut(), &|| true).unwrap_err();
    assert!(error.contains("limit"), "{error}");
}

/// Host rejects the read: take the fallback; never treat "rejected" as "empty".
#[test]
fn a_rejecting_host_is_reported_as_rejected() {
    reset(three_event_table());
    REJECT_ALL.with(|cell| *cell.borrow_mut() = true);
    match read_all_events(&api(), std::ptr::null_mut(), &|| true).unwrap() {
        EventTableRead::Rejected(_) => {}
        EventTableRead::Table(_) => panic!("拒绝不许被读成一张表"),
    }
}

/// The count says there are notes => read notes only; the controller surface is read-only (I710).
#[test]
fn a_nonzero_count_degrades_to_notes_only() {
    let counts = MidiEventCounts {
        notes: 3,
        controllers: 0,
        text: 0,
    };
    assert_eq!(
        degrade_without_an_event_table(Some(counts)),
        DegradeWithoutTable::NotesOnly
    );
    // Controllers alone also count as content: they cannot be written back either.
    assert_eq!(
        degrade_without_an_event_table(Some(MidiEventCounts {
            notes: 0,
            controllers: 4,
            text: 0,
        })),
        DegradeWithoutTable::NotesOnly
    );
}

/// Count unreadable, or explicitly no content => empty is the answer (users must be able to
/// empty a take).
#[test]
fn a_missing_or_zero_count_is_an_empty_table() {
    assert_eq!(
        degrade_without_an_event_table(None),
        DegradeWithoutTable::Empty
    );
    assert_eq!(
        degrade_without_an_event_table(Some(MidiEventCounts {
            notes: 0,
            controllers: 0,
            text: 0,
        })),
        DegradeWithoutTable::Empty
    );
    assert!(ensure_the_empty_table_is_trustworthy(None).is_ok());
    assert!(ensure_the_empty_table_is_trustworthy(Some(MidiEventCounts {
        notes: 0,
        controllers: 0,
        text: 0,
    }))
    .is_ok());
}

/// An empty table with a non-zero count is a real fault: not empty, or the next write-back
/// would delete notes the user cannot see.
#[test]
fn an_empty_table_with_a_nonzero_count_is_a_failure() {
    let error = ensure_the_empty_table_is_trustworthy(Some(MidiEventCounts {
        notes: 3,
        controllers: 0,
        text: 0,
    }))
    .unwrap_err();
    assert!(
        error.starts_with("host_midi_events_empty_but_counted"),
        "前端按这个前缀选文案：{error}"
    );
}
