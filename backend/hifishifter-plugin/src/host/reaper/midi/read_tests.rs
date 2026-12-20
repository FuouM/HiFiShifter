use super::{
    degrade_without_an_event_table, ensure_the_empty_table_is_trustworthy, read_all_events,
    DegradeWithoutTable, EventTableRead, MidiApi, MidiEventCounts, INITIAL_EVENT_TABLE_BYTES,
    MAX_EVENT_TABLE_BYTES,
};
use std::cell::RefCell;
use std::ffi::{c_char, c_void};

thread_local! {
    /// 假宿主这条 take 的事件表字节。
    static TABLE: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    /// 假宿主收到的 NULL 查询次数 —— 旧实现的形状，必须恒为 0（I708）。
    static NULL_QUERIES: RefCell<usize> = const { RefCell::new(0) };
    /// 假宿主声称“需要这么大”，但不真的存这么多字节（用于测上限）。
    static CLAIMED_SIZE: RefCell<Option<usize>> = const { RefCell::new(None) };
    /// 假宿主是否无条件拒绝读取。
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

/// 假 `MIDI_GetAllEvts`：**按 REAPER 的真实语义**回答。
///
/// 查询模式（`buf == NULL`）返回 false 并把需要的字节数写进 `*bufsz` ——
/// 这正是旧实现误读成“读取失败”的那个回答。缓冲区不够时同样返回 false 并
/// 写回需要的字节数；够了就拷贝并返回 true。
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

/// 一条 **36 字节**的事件表：note-on + note-off + 一条 CC1。
///
/// 【为什么正好 36 字节】真机上 ReaScript 在同一条 take 上读到的正是 36 字节
/// （计划 §0.2）。每条事件 = 4 字节 delta + 1 字节 flags + 4 字节长度 + 消息，
/// 三条三字节消息 ⇒ 3 × 12。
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

/// **回归 E1：有音符的 take 必须从事件表读出来。**
///
/// 【现场】REAPER 7.85 的插件上下文里 `MIDI_GetAllEvts(take, NULL, &size)`
/// 恒返回 false，旧实现据此判“读不出来”，于是每一次读取都走 `MIDI_GetNote`
/// 兜底 —— 控制器面永远空。这条用例同时断言“没有发生 NULL 查询”。
#[test]
fn a_take_with_events_is_read_through_a_real_buffer() {
    reset(three_event_table());
    let outcome = read_all_events(&api(), std::ptr::null_mut(), &|| true).unwrap();
    match outcome {
        EventTableRead::Table(bytes) => {
            assert_eq!(bytes.len(), 36, "整表原样读出");
            // 控制器事件也在里面 —— 这正是旧实现永远读不到的那部分。
            assert!(bytes.windows(3).any(|window| window == [0xB0, 1, 64]));
        }
        EventTableRead::Rejected(reason) => panic!("不该被拒绝：{reason}"),
    }
    assert_eq!(null_queries(), 0, "读路径不得使用 NULL 查询（I708）");
}

/// **回归 E2：空 take 是空表，不是失败。**
///
/// 【现场】用户把一条 take 的音符全删掉之后，插件报
/// 「宿主 MIDI 事件表读取失败」，画布永远停在删除前。
#[test]
fn an_empty_take_is_an_empty_table_not_a_failure() {
    reset(Vec::new());
    let outcome = read_all_events(&api(), std::ptr::null_mut(), &|| true).unwrap();
    match outcome {
        EventTableRead::Table(bytes) => assert!(bytes.is_empty(), "空是 0 字节"),
        EventTableRead::Rejected(reason) => panic!("空 take 不许被拒绝：{reason}"),
    }
}

/// 比第一次申请的缓冲区更大的表：按宿主写回的需要的字节数增长重试一次。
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

/// 超过硬上限的表：报错，而不是无限申请内存。
#[test]
fn a_table_over_the_hard_limit_is_an_error() {
    reset(Vec::new());
    CLAIMED_SIZE.with(|cell| *cell.borrow_mut() = Some(MAX_EVENT_TABLE_BYTES + 1));
    let error = read_all_events(&api(), std::ptr::null_mut(), &|| true).unwrap_err();
    assert!(error.contains("limit"), "{error}");
}

/// 宿主拒绝读取：这一支必须能走兜底，而不是把“拒绝”当成“空”。
#[test]
fn a_rejecting_host_is_reported_as_rejected() {
    reset(three_event_table());
    REJECT_ALL.with(|cell| *cell.borrow_mut() = true);
    match read_all_events(&api(), std::ptr::null_mut(), &|| true).unwrap() {
        EventTableRead::Rejected(_) => {}
        EventTableRead::Table(_) => panic!("拒绝不许被读成一张表"),
    }
}

/// 计数说有音符 ⇒ 只能读音符，控制器面只读（I710）。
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
    // 只有控制器也是“有内容”：它们同样写不回去。
    assert_eq!(
        degrade_without_an_event_table(Some(MidiEventCounts {
            notes: 0,
            controllers: 4,
            text: 0,
        })),
        DegradeWithoutTable::NotesOnly
    );
}

/// 计数也读不出来、或明确说没有内容 ⇒ 空是答案（用户必须能清空一条 take）。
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

/// **空表 + 非零计数 = 真故障。** 不许当空：下一次写回会删掉用户看不见的音符。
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
