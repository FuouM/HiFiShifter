use super::*;
use crate::Instance;
use hifishifter_plugin_core::component_state::ComponentState;

/// Test host: limits every read/write to `max_chunk` bytes and can fail on a given call count.
struct TestStream {
    data: Vec<u8>,
    max_chunk: usize,
    read_offset: usize,
    fail_on_call: Option<usize>,
    calls: usize,
}

unsafe extern "C" fn short_write(
    stream: *const clap_ostream_t,
    buffer: *const c_void,
    size: u64,
) -> i64 {
    let state = unsafe { &mut *(*stream).ctx.cast::<TestStream>() };
    state.calls += 1;
    if state.fail_on_call == Some(state.calls) {
        return -1;
    }
    let n = (size as usize).min(state.max_chunk);
    if n == 0 {
        return 0;
    }
    let src = unsafe { std::slice::from_raw_parts(buffer.cast::<u8>(), n) };
    state.data.extend_from_slice(src);
    n as i64
}

unsafe extern "C" fn short_read(
    stream: *const clap_istream_t,
    buffer: *mut c_void,
    size: u64,
) -> i64 {
    let state = unsafe { &mut *(*stream).ctx.cast::<TestStream>() };
    state.calls += 1;
    if state.fail_on_call == Some(state.calls) {
        return -1;
    }
    let remaining = state.data.len().saturating_sub(state.read_offset);
    if remaining == 0 {
        return 0;
    }
    let n = (size as usize).min(state.max_chunk).min(remaining);
    let dst = unsafe { std::slice::from_raw_parts_mut(buffer.cast::<u8>(), n) };
    dst.copy_from_slice(&state.data[state.read_offset..state.read_offset + n]);
    state.read_offset += n;
    n as i64
}

fn ostream(state: &mut TestStream) -> clap_ostream_t {
    clap_ostream_t {
        ctx: (state as *mut TestStream).cast(),
        write: Some(short_write),
    }
}
fn istream(state: &mut TestStream) -> clap_istream_t {
    clap_istream_t {
        ctx: (state as *mut TestStream).cast(),
        read: Some(short_read),
    }
}

/// An instance record shaped like the host's; the caller is responsible for `release_instance`.
fn instance() -> *const clap_plugin_t {
    let owner =
        std::sync::Arc::new(hifishifter_plugin::render::extension::ExtensionOwner::default());
    let route = hifishifter_plugin::editor::RouteLease::new(&owner);
    let instance = Box::into_raw(Box::new(Instance {
        audio: crate::audio::AudioState::default(),
        host: std::ptr::null(),
        plugin: std::ptr::null(),
        owner,
        ara: None,
        initialized: std::sync::atomic::AtomicBool::new(false),
        active: std::sync::atomic::AtomicBool::new(false),
        processing: std::sync::atomic::AtomicBool::new(false),
        in_process: std::sync::atomic::AtomicBool::new(false),
        route,
        timer_id: std::sync::atomic::AtomicU32::new(u32::MAX),
    }));
    let plugin = Box::into_raw(Box::new(clap_plugin_t {
        desc: std::ptr::null(),
        plugin_data: instance.cast(),
        init: None,
        destroy: None,
        activate: None,
        deactivate: None,
        start_processing: None,
        stop_processing: None,
        reset: None,
        process: None,
        get_extension: None,
        on_main_thread: None,
    }));
    plugin as *const clap_plugin_t
}

unsafe fn release_instance(plugin: *const clap_plugin_t) {
    let plugin = plugin.cast_mut();
    let data = unsafe { (*plugin).plugin_data };
    unsafe { drop(Box::from_raw(data.cast::<Instance>())) };
    unsafe { drop(Box::from_raw(plugin)) };
}

#[test]
fn partial_writes_are_retried_until_the_whole_container_is_written() {
    let bytes = b"a container longer than one chunk".to_vec();
    let mut state = TestStream {
        data: Vec::new(),
        max_chunk: 7,
        read_offset: 0,
        fail_on_call: None,
        calls: 0,
    };
    let stream = ostream(&mut state);
    assert!(unsafe { write_all(&stream, &bytes) });
    assert_eq!(state.data, bytes, "短写宿主必须收到完整容器");
    assert!(state.calls > 1, "单块写完说明没有真正模拟短写宿主");
}

#[test]
fn partial_reads_do_not_truncate_the_container() {
    let bytes = b"a container longer than one chunk".to_vec();
    let mut state = TestStream {
        data: bytes.clone(),
        max_chunk: 5,
        read_offset: 0,
        fail_on_call: None,
        calls: 0,
    };
    let stream = istream(&mut state);
    let read = unsafe { read_all(&stream) }.expect("short reads must still reach EOF");
    assert_eq!(read, bytes, "短读不能被误判成 EOF");
    assert!(state.calls > 1);
}

#[test]
fn a_write_error_fails_the_save_instead_of_accepting_a_prefix() {
    let mut state = TestStream {
        data: Vec::new(),
        // The chunk must be smaller than the payload, or the first call writes everything and the
        // injected error is never reached.
        max_chunk: 8,
        read_offset: 0,
        fail_on_call: Some(2),
        calls: 0,
    };
    let stream = ostream(&mut state);
    assert!(!unsafe { write_all(&stream, b"payload payload payload") });
}

#[test]
fn a_read_error_fails_the_load_instead_of_accepting_a_prefix() {
    let mut state = TestStream {
        data: b"payload payload payload".to_vec(),
        max_chunk: 64,
        read_offset: 0,
        fail_on_call: Some(2),
        calls: 0,
    };
    let stream = istream(&mut state);
    let error = unsafe { read_all(&stream) }.unwrap_err();
    assert!(error.contains("read error"), "{error}");
}

#[test]
fn a_zero_length_write_is_an_error_not_an_infinite_loop() {
    let mut state = TestStream {
        data: Vec::new(),
        max_chunk: 0,
        read_offset: 0,
        fail_on_call: None,
        calls: 0,
    };
    let stream = ostream(&mut state);
    assert!(!unsafe { write_all(&stream, b"payload") });
}

#[test]
fn an_empty_stream_is_a_valid_end_of_state() {
    let mut state = TestStream {
        data: Vec::new(),
        max_chunk: 64,
        read_offset: 0,
        fail_on_call: None,
        calls: 0,
    };
    let stream = istream(&mut state);
    assert_eq!(unsafe { read_all(&stream) }.unwrap(), Vec::<u8>::new());
}

/// End to end: real `clap_plugin_t` -> `state_save` -> short-write stream -> `state_load`. Pins
/// that the archive goes through the shared codec: saving must encode on the spot (an instance that
/// never loaded used to save an empty container), the output must decode with
/// `ComponentState::decode`, and it must be byte-stable after another load -> save round.
#[test]
fn state_round_trips_through_the_c_abi_with_short_streams() {
    let plugin = instance();
    let mut sink = TestStream {
        data: Vec::new(),
        max_chunk: 7,
        read_offset: 0,
        fail_on_call: None,
        calls: 0,
    };
    let output = ostream(&mut sink);
    assert!(unsafe { state_save(plugin, &output) });
    let saved = ComponentState::decode(&sink.data).expect("保存的载荷必须是可读的组件存档");
    assert!(!saved.edits.is_empty(), "存档必须带一份编辑载荷");

    // 1) Two consecutive saves must be byte-identical: a difference means content-unrelated noise
    // in the archive.
    let mut second = TestStream {
        data: Vec::new(),
        max_chunk: 7,
        read_offset: 0,
        fail_on_call: None,
        calls: 0,
    };
    let output = ostream(&mut second);
    assert!(unsafe { state_save(plugin, &output) });
    assert_eq!(second.data, sink.data, "同一次会话的重复保存必须逐字稳定");

    // 2) After reading back, a readable payload can still be saved (restore -> save yields no bad
    // container).
    let mut source = TestStream {
        data: sink.data.clone(),
        max_chunk: 5,
        read_offset: 0,
        fail_on_call: None,
        calls: 0,
    };
    let input = istream(&mut source);
    assert!(unsafe { state_load(plugin, &input) });
    let mut third = TestStream {
        data: Vec::new(),
        max_chunk: 7,
        read_offset: 0,
        fail_on_call: None,
        calls: 0,
    };
    let output = ostream(&mut third);
    assert!(unsafe { state_save(plugin, &output) });
    assert!(
        ComponentState::decode(&third.data).is_ok(),
        "恢复之后保存出来的载荷仍必须是可读容器"
    );

    unsafe { release_instance(plugin) };
}

/// Loading must hand the capture inventory back to the capture store: the only path for "takes
/// are still there after reopening the project".
#[test]
fn a_load_restores_the_capture_manifest_through_the_shared_path() {
    let source = instance();
    let manifest = unsafe { crate::instance(source) }
        .unwrap()
        .owner
        .capture()
        .manifest();
    let container = ComponentState {
        edits: b"{}".to_vec(),
        capture: Some(serde_json::to_vec(&manifest).unwrap()),
        capture_edits: None,
    }
    .encode();

    let target = instance();
    let mut stream = TestStream {
        data: container,
        max_chunk: 3,
        read_offset: 0,
        fail_on_call: None,
        calls: 0,
    };
    let input = istream(&mut stream);
    assert!(unsafe { state_load(target, &input) });
    assert_eq!(
        unsafe { crate::instance(target) }
            .unwrap()
            .owner
            .capture()
            .manifest(),
        manifest,
        "清单必须经共享恢复路径回到捕获存储"
    );

    unsafe { release_instance(source) };
    unsafe { release_instance(target) };
}

/// An unreadable old payload should only lose that edit and not fail the host's project load.
#[test]
fn an_unreadable_payload_does_not_fail_the_host_load() {
    let plugin = instance();
    let mut stream = TestStream {
        data: b"this is not a component state".to_vec(),
        max_chunk: 64,
        read_offset: 0,
        fail_on_call: None,
        calls: 0,
    };
    let input = istream(&mut stream);
    assert!(
        unsafe { state_load(plugin, &input) },
        "读不出来的存档不能让宿主认为整份工程加载失败"
    );
    unsafe { release_instance(plugin) };
}
