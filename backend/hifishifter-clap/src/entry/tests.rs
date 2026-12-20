use super::*;
use std::sync::atomic::AtomicBool;

/// 造一个与宿主给的形状完全一致的实例记录，用于直接跑生命周期回调。
/// 返回的 `clap_plugin_t` 保持在栈上；测试结束前手动释放 `Instance`。
fn fixture() -> (clap_plugin_t, *mut Instance) {
    let owner =
        std::sync::Arc::new(hifishifter_plugin::render::extension::ExtensionOwner::default());
    let route = hifishifter_plugin::editor::RouteLease::new(&owner);
    let instance = Box::into_raw(Box::new(Instance {
        audio: audio::AudioState::default(),
        host: std::ptr::null(),
        plugin: std::ptr::null(),
        owner,
        ara: None,
        initialized: AtomicBool::new(false),
        active: AtomicBool::new(false),
        processing: AtomicBool::new(false),
        in_process: AtomicBool::new(false),
        route,
        timer_id: std::sync::atomic::AtomicU32::new(u32::MAX),
    }));
    let plugin = clap_plugin_t {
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
    };
    (plugin, instance)
}
fn release(plugin: &mut clap_plugin_t, instance: *mut Instance) {
    plugin.plugin_data = std::ptr::null_mut();
    unsafe { drop(Box::from_raw(instance)) };
}

// 与 VST3 `realtime_tests.rs` 同一手法：装一个只计数不落盘的 logger，
// 在"音频线程回调"标志为真的窗口里断言 `plugin_process` 全程零日志。
// `plugin_process_body` 里的两处拒绝与外层的 panic 路径都必须只写原子量。
std::thread_local! {
    static IN_REALTIME_CALLBACK: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
    static REALTIME_LOGS: std::cell::Cell<usize> =
        const { std::cell::Cell::new(0) };
}

struct ObservingLogger;

impl log::Log for ObservingLogger {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }
    fn log(&self, _: &log::Record<'_>) {
        if IN_REALTIME_CALLBACK.with(std::cell::Cell::get) {
            REALTIME_LOGS.with(|count| count.set(count.get() + 1));
        }
    }
    fn flush(&self) {}
}

/// 安装一次观察 logger；并发用例各自以 thread-local 标志隔离，互不干扰。
fn install_observing_logger() {
    static LOGGER: ObservingLogger = ObservingLogger;
    let _ = log::set_logger(&LOGGER);
    log::set_max_level(log::LevelFilter::Info);
}

/// panic 被外层 catch_unwind 拦下：共享 panic 计数 +1、返回错误码、零日志。
/// 这条用例专门钉住 B2 的回归——内层再包 guard_ffi 会让计数恒为 0。
#[test]
fn audio_callback_panic_is_counted_without_logging() {
    install_observing_logger();
    let (mut plugin, instance) = fixture();
    let ptr: *const clap_plugin_t = &raw const plugin;
    let host = crate::abi::clap_host_t {
        clap_version: CLAP_VERSION,
        host_data: std::ptr::null_mut(),
        name: c"probe".as_ptr(),
        vendor: c"probe".as_ptr(),
        url: c"probe".as_ptr(),
        version: c"1".as_ptr(),
        get_extension: None,
        request_restart: None,
        request_process: None,
        request_callback: None,
    };
    unsafe { (*instance).host = &raw const host };
    assert!(unsafe { plugin_init(ptr) });
    assert!(unsafe { plugin_activate(ptr, 48_000.0, 1, 512) });
    assert!(unsafe { start_processing(ptr) });

    let process = clap_process_t {
        steady_time: 0,
        frames_count: 0,
        transport: std::ptr::null(),
        audio_inputs: std::ptr::null(),
        audio_outputs: std::ptr::null_mut(),
        audio_inputs_count: 0,
        audio_outputs_count: 0,
        in_events: std::ptr::null(),
        out_events: std::ptr::null(),
    };
    let panics_before = hifishifter_plugin::audio_stats::panic_count();
    panic_injection::arm();
    IN_REALTIME_CALLBACK.with(|flag| flag.set(true));
    let code = unsafe { plugin_process(ptr, &raw const process) };
    IN_REALTIME_CALLBACK.with(|flag| flag.set(false));
    panic_injection::disarm();

    assert_eq!(code, CLAP_PROCESS_ERROR);
    assert_eq!(
        hifishifter_plugin::audio_stats::panic_count(),
        panics_before + 1,
        "the outer catch_unwind must see the panic and count it"
    );
    assert_eq!(REALTIME_LOGS.with(std::cell::Cell::get), 0);
    // panic 越过了 body 的正常返回路径：in_process 重入标志必须已被 RAII
    // 守卫清掉。旧实现把它留在 true —— 之后的每一块都被当成"并发调用"
    // 拒绝，实例静音到销毁重建。
    assert!(
        !unsafe { (*instance).in_process.load(Ordering::Acquire) },
        "the re-entrancy flag must be cleared even when the body panics"
    );
    unsafe {
        stop_processing(ptr);
        plugin_deactivate(ptr);
    }
    release(&mut plugin, instance);
}

#[test]
fn activate_requires_init_and_rejects_duplicates() {
    let (mut plugin, instance) = fixture();
    let ptr: *const clap_plugin_t = &raw const plugin;
    // 未 init 就 activate：必须拒绝。
    assert!(!unsafe { plugin_activate(ptr, 48_000.0, 1, 512) });
    // 用一个假的 host 让 init 通过（log_host::install 会安全跳过空扩展）。
    let host = crate::abi::clap_host_t {
        clap_version: CLAP_VERSION,
        host_data: std::ptr::null_mut(),
        name: c"probe".as_ptr(),
        vendor: c"probe".as_ptr(),
        url: c"probe".as_ptr(),
        version: c"1".as_ptr(),
        get_extension: None,
        request_restart: None,
        request_process: None,
        request_callback: None,
    };
    unsafe { (*instance).host = &raw const host };
    assert!(unsafe { plugin_init(ptr) });
    assert!(!unsafe { plugin_init(ptr) }, "duplicate init must fail");
    assert!(unsafe { plugin_activate(ptr, 48_000.0, 1, 512) });
    assert!(
        !unsafe { plugin_activate(ptr, 48_000.0, 1, 512) },
        "duplicate activate must fail"
    );
    assert!(unsafe { start_processing(ptr) });
    assert!(
        !unsafe { start_processing(ptr) },
        "duplicate start_processing must fail"
    );
    unsafe {
        stop_processing(ptr);
        plugin_deactivate(ptr);
    }
    release(&mut plugin, instance);
}

#[test]
fn process_is_rejected_before_start_processing() {
    let (mut plugin, instance) = fixture();
    let invalid_before = hifishifter_plugin::audio_stats::rejection_stats().0;
    let ptr: *const clap_plugin_t = &raw const plugin;
    let host = crate::abi::clap_host_t {
        clap_version: CLAP_VERSION,
        host_data: std::ptr::null_mut(),
        name: c"probe".as_ptr(),
        vendor: c"probe".as_ptr(),
        url: c"probe".as_ptr(),
        version: c"1".as_ptr(),
        get_extension: None,
        request_restart: None,
        request_process: None,
        request_callback: None,
    };
    unsafe { (*instance).host = &raw const host };
    assert!(unsafe { plugin_init(ptr) });
    assert!(unsafe { plugin_activate(ptr, 48_000.0, 1, 512) });
    let process = clap_process_t {
        steady_time: 0,
        frames_count: 0,
        transport: std::ptr::null(),
        audio_inputs: std::ptr::null(),
        audio_outputs: std::ptr::null_mut(),
        audio_inputs_count: 0,
        audio_outputs_count: 0,
        in_events: std::ptr::null(),
        out_events: std::ptr::null(),
    };
    assert_eq!(
        unsafe { plugin_process(ptr, &raw const process) },
        CLAP_PROCESS_ERROR,
        "process before start_processing must fail"
    );
    // 逐块拒绝只写原子计数，不碰文件日志锁（VST3 同等路径零日志）。
    assert_eq!(
        hifishifter_plugin::audio_stats::rejection_stats().0,
        invalid_before + 1,
        "rejection must be counted once, not logged"
    );
    assert!(unsafe { start_processing(ptr) });
    assert_eq!(
        unsafe { plugin_process(ptr, &raw const process) },
        CLAP_PROCESS_CONTINUE
    );
    unsafe {
        stop_processing(ptr);
        plugin_deactivate(ptr);
    }
    release(&mut plugin, instance);
}

/// **未绑定文档的 ARA 实例必须把宿主原声原样送出去**。
///
/// 【为什么这条必须存在】CLAP 的 ARA 实例现在整块走**共享渲染通路**
/// （`ExtensionOwner::process_audio`）。那条路在“没有文档”时的正确结论是**直通**，
/// 而不是静音 —— 宿主只是把一个普通插入插在轨上，用户必须听见原声。这条用例把
/// “共享通路确实接上了”与“退化结论正确”两件事一起钉住：它同时断言实例有绑定器
/// （否则测的只是回退通路）与输出逐样本等于输入。
#[test]
fn an_ara_instance_without_a_document_passes_host_audio_through() {
    let (mut plugin, instance) = fixture();
    let ptr: *const clap_plugin_t = &raw const plugin;
    let host = crate::abi::clap_host_t {
        clap_version: CLAP_VERSION,
        host_data: std::ptr::null_mut(),
        name: c"probe".as_ptr(),
        vendor: c"probe".as_ptr(),
        url: c"probe".as_ptr(),
        version: c"1".as_ptr(),
        get_extension: None,
        request_restart: None,
        request_process: None,
        request_callback: None,
    };
    unsafe { (*instance).host = &raw const host };
    assert!(unsafe { plugin_init(ptr) });
    assert!(
        unsafe { (*instance).ara.is_some() },
        "this case only means something when the instance has an ARA binder"
    );
    assert!(unsafe { plugin_activate(ptr, 48_000.0, 1, 512) });
    assert!(unsafe { start_processing(ptr) });

    const FRAMES: usize = 256;
    let left: Vec<f32> = (0..FRAMES).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
    let right: Vec<f32> = (0..FRAMES).map(|i| (i as f32 * 0.03).cos() * 0.5).collect();
    let mut out_left = vec![0.0_f32; FRAMES];
    let mut out_right = vec![0.0_f32; FRAMES];
    let mut transport = crate::abi::clap_event_transport_t {
        header: crate::abi::clap_event_header_t {
            size: std::mem::size_of::<crate::abi::clap_event_transport_t>() as u32,
            time: 0,
            space_id: 0,
            type_: crate::abi::CLAP_EVENT_TRANSPORT,
            flags: 0,
        },
        flags: crate::abi::transport_flags::HAS_SECONDS_TIMELINE
            | crate::abi::transport_flags::IS_PLAYING,
        song_pos_beats: 0,
        song_pos_seconds: 0,
        tempo: 120.0,
        tempo_inc: 0.0,
        loop_start_beats: 0,
        loop_end_beats: 0,
        loop_start_seconds: 0,
        loop_end_seconds: 0,
        bar_start: 0,
        bar_number: 0,
        tsig_num: 4,
        tsig_denom: 4,
    };
    let mut in_planes: [*mut f32; 2] = [left.as_ptr() as *mut f32, right.as_ptr() as *mut f32];
    let mut out_planes: [*mut f32; 2] = [out_left.as_mut_ptr(), out_right.as_mut_ptr()];
    let input = crate::abi::clap_audio_buffer_t {
        data32: in_planes.as_mut_ptr(),
        data64: std::ptr::null_mut(),
        channel_count: 2,
        latency: 0,
        constant_mask: 0,
    };
    let mut output = crate::abi::clap_audio_buffer_t {
        data32: out_planes.as_mut_ptr(),
        data64: std::ptr::null_mut(),
        channel_count: 2,
        latency: 0,
        constant_mask: 0,
    };
    let process = clap_process_t {
        steady_time: 0,
        frames_count: FRAMES as u32,
        transport: &mut transport,
        audio_inputs: &input,
        audio_outputs: &mut output,
        audio_inputs_count: 1,
        audio_outputs_count: 1,
        in_events: std::ptr::null(),
        out_events: std::ptr::null(),
    };
    assert_eq!(
        unsafe { plugin_process(ptr, &raw const process) },
        CLAP_PROCESS_CONTINUE
    );
    assert_eq!(
        out_left, left,
        "the host signal must reach the output unchanged"
    );
    assert_eq!(
        out_right, right,
        "the host signal must reach the output unchanged"
    );
    unsafe {
        stop_processing(ptr);
        plugin_deactivate(ptr);
    }
    release(&mut plugin, instance);
}
/// **端到端验收**：宿主播放 → 页面按捕获 → 录制 → 停止 → 时间线上出现片段。
///
/// 【为什么这条必须存在】前面的用例各自只验证一段（存储、协议、音频适配）。
/// 用户报障的形态恰恰是"每一段都绿、合起来什么都不动"——接线处的错误（`process`
/// 没喂捕获、页面命令走错实例、回执形状不对）只有把整条链跑一遍才看得见。
/// 这里走的是与真实编辑器同一条路：C ABI 的 process 回调 + `protocol::reply`。
#[test]
fn a_host_playback_produces_a_clip_through_the_plugin_entry() {
    let (mut plugin, instance) = fixture();
    let ptr: *const clap_plugin_t = &raw const plugin;
    let host = crate::abi::clap_host_t {
        clap_version: CLAP_VERSION,
        host_data: std::ptr::null_mut(),
        name: c"probe".as_ptr(),
        vendor: c"probe".as_ptr(),
        url: c"probe".as_ptr(),
        version: c"1".as_ptr(),
        get_extension: None,
        request_restart: None,
        request_process: None,
        request_callback: None,
    };
    unsafe { (*instance).host = &raw const host };
    assert!(unsafe { plugin_init(ptr) });
    assert!(unsafe { plugin_activate(ptr, 48_000.0, 1, 512) });
    assert!(unsafe { start_processing(ptr) });

    // 【为什么走视图端口】编辑命令只有一套实现（`EditorPort` → 会话 / 捕获命令）；
    // 直接调协议层的命令表测的会是另一条早已删除的路。
    let port = hifishifter_plugin::editor::port::EditorPort::new(
        std::sync::Arc::clone(&unsafe { crate::instance(ptr) }.expect("instance").owner),
        "v",
    );
    let reply = |command: &str, args: serde_json::Value| {
        let request = serde_json::json!({ "id": 1, "viewId": "v", "version": 1, "command": command, "args": args });
        port.reply(&request)
    };

    // 页面在用户按键之前就能读到"能录"。
    assert_eq!(
        reply("capture_status", serde_json::Value::Null)["value"]["canCapture"],
        true
    );
    assert_eq!(reply("capture_start", serde_json::Value::Null)["ok"], true);

    // 宿主播放：每块 480 帧、位置按块长推进。
    let left: Vec<f32> = (0..480).map(|i| (i as f32 * 0.05).sin()).collect();
    let right = left.clone();
    let mut out_left = vec![0.0_f32; 480];
    let mut out_right = vec![0.0_f32; 480];
    for block in 0..40_i64 {
        let mut transport = crate::abi::clap_event_transport_t {
            header: crate::abi::clap_event_header_t {
                size: std::mem::size_of::<crate::abi::clap_event_transport_t>() as u32,
                time: 0,
                space_id: 0,
                type_: crate::abi::CLAP_EVENT_TRANSPORT,
                flags: 0,
            },
            flags: crate::abi::transport_flags::HAS_SECONDS_TIMELINE
                | crate::abi::transport_flags::IS_PLAYING,
            song_pos_beats: 0,
            song_pos_seconds: (block as f64 * 480.0 / 48_000.0 * crate::abi::CLAP_SECTIME_FACTOR)
                .round() as i64,
            tempo: 120.0,
            tempo_inc: 0.0,
            loop_start_beats: 0,
            loop_end_beats: 0,
            loop_start_seconds: 0,
            loop_end_seconds: 0,
            bar_start: 0,
            bar_number: 0,
            tsig_num: 4,
            tsig_denom: 4,
        };
        let mut in_planes: [*mut f32; 2] = [left.as_ptr() as *mut f32, right.as_ptr() as *mut f32];
        let mut out_planes: [*mut f32; 2] = [out_left.as_mut_ptr(), out_right.as_mut_ptr()];
        let input = crate::abi::clap_audio_buffer_t {
            data32: in_planes.as_mut_ptr(),
            data64: std::ptr::null_mut(),
            channel_count: 2,
            latency: 0,
            constant_mask: 0,
        };
        let mut output = crate::abi::clap_audio_buffer_t {
            data32: out_planes.as_mut_ptr(),
            data64: std::ptr::null_mut(),
            channel_count: 2,
            latency: 0,
            constant_mask: 0,
        };
        let process = clap_process_t {
            steady_time: block * 480,
            frames_count: 480,
            transport: &mut transport,
            audio_inputs: &input,
            audio_outputs: &mut output,
            audio_inputs_count: 1,
            audio_outputs_count: 1,
            in_events: std::ptr::null(),
            out_events: std::ptr::null(),
        };
        assert_eq!(
            unsafe { plugin_process(ptr, &raw const process) },
            CLAP_PROCESS_CONTINUE
        );
    }

    let status = reply("capture_status", serde_json::Value::Null);
    assert_eq!(status["value"]["state"], "recording", "{status}");
    // 光标跟着宿主走：40 块 × 480 帧 = 0.4 s。
    let transport = reply("get_playback_state", serde_json::Value::Null);
    let position = transport["value"]["position_sec"].as_f64().unwrap_or(-1.0);
    assert!((position - 0.392).abs() < 0.02, "position was {position}");

    let stopped = reply("capture_stop", serde_json::Value::Null);
    assert_eq!(stopped["value"]["status"]["takeCount"], 1, "{stopped}");
    let timeline = reply("get_timeline_state", serde_json::Value::Null);
    let clips = timeline["value"]["clips"].as_array().expect("clips");
    assert_eq!(clips.len(), 1, "expected exactly one clip: {timeline}");
    let source = clips[0]["source_path"].as_str().expect("source path");
    let args = serde_json::json!({ "sourcePath": source, "level": 0 });
    let mipmap = reply("get_waveform_mipmap_binary", args);
    assert!(
        mipmap["value"]
            .as_str()
            .is_some_and(|data| !data.is_empty()),
        "the clip must serve waveform peaks: {mipmap}"
    );
    // 时间线版本必须前进，否则编辑器永远不会重取 —— 用户看到的就是"没有片段"。
    let apply = reply("plugin_get_apply_state", serde_json::Value::Null);
    assert_eq!(apply["value"]["mode"], "capture", "{apply}");
    // 【为什么看 host_version 而不是 generation】前端判“要不要重取时间线”读的是
    // host_version（`pluginApplyStore.poll`），generation 只是渲染阶段的计数。
    // 两个字段各有各的含义，这里钉的是**界面真的会刷新**那一条。
    assert!(
        apply["value"]["host_version"].as_u64().unwrap_or(0) >= 1,
        "the host version must advance after a capture, or the timeline never refreshes: {apply}"
    );

    unsafe {
        stop_processing(ptr);
        plugin_deactivate(ptr);
    }
    release(&mut plugin, instance);
}

/// **非 ARA（Capture）形态下，普通播放也必须驱动播放光标。**
///
/// 【为什么这条必须存在】宿主采样通道（`ExtensionOwner::observe_transport`）此前
/// 只由 VST3 外壳调用：CLAP 的 `process` 通路里根本没有这个调用点。于是现场出现
/// 一个很奇怪的分裂 —— **捕获时光标跟随，普通播放时不动**：前者走
/// `publish_capture_block`，后者本该走宿主采样通道，而那条通道在 CLAP 上从未接通。
/// 两种表现并存让它看起来像前端问题，实际是整条通道缺失。
///
/// 这条用例刻意**不调用 capture_start**：它要证明的就是"没有捕获时也有位置"。
#[test]
fn a_plain_host_playback_moves_the_playhead_without_capturing() {
    let (mut plugin, instance) = fixture();
    let ptr: *const clap_plugin_t = &raw const plugin;
    let host = crate::abi::clap_host_t {
        clap_version: CLAP_VERSION,
        host_data: std::ptr::null_mut(),
        name: c"probe".as_ptr(),
        vendor: c"probe".as_ptr(),
        url: c"probe".as_ptr(),
        version: c"1".as_ptr(),
        get_extension: None,
        request_restart: None,
        request_process: None,
        request_callback: None,
    };
    unsafe { (*instance).host = &raw const host };
    assert!(unsafe { plugin_init(ptr) });
    assert!(unsafe { plugin_activate(ptr, 48_000.0, 1, 512) });
    assert!(unsafe { start_processing(ptr) });
    let owner = std::sync::Arc::clone(&unsafe { crate::instance(ptr) }.expect("instance").owner);
    let port =
        hifishifter_plugin::editor::port::EditorPort::new(std::sync::Arc::clone(&owner), "v");
    let reply = |command: &str| {
        let request = serde_json::json!({ "id": 1, "viewId": "v", "version": 1, "command": command, "args": serde_json::Value::Null });
        port.reply(&request)
    };

    // 一开始没有任何宿主块：位置是 0，且没在播放。
    assert_eq!(reply("get_playback_state")["value"]["is_playing"], false);

    const FRAMES: usize = 480;
    let mut out_left = vec![0.0_f32; FRAMES];
    let mut out_right = vec![0.0_f32; FRAMES];
    let mut feed = |playing: bool, block: i64| {
        let seconds = block as f64 * FRAMES as f64 / 48_000.0;
        let mut transport = crate::abi::clap_event_transport_t {
            header: crate::abi::clap_event_header_t {
                size: std::mem::size_of::<crate::abi::clap_event_transport_t>() as u32,
                time: 0,
                space_id: 0,
                type_: crate::abi::CLAP_EVENT_TRANSPORT,
                flags: 0,
            },
            flags: crate::abi::transport_flags::HAS_SECONDS_TIMELINE
                | if playing {
                    crate::abi::transport_flags::IS_PLAYING
                } else {
                    0
                },
            song_pos_beats: 0,
            song_pos_seconds: (seconds * crate::abi::CLAP_SECTIME_FACTOR).round() as i64,
            tempo: 120.0,
            tempo_inc: 0.0,
            loop_start_beats: 0,
            loop_end_beats: 0,
            loop_start_seconds: 0,
            loop_end_seconds: 0,
            bar_start: 0,
            bar_number: 0,
            tsig_num: 4,
            tsig_denom: 4,
        };
        let live: Vec<f32> = (0..FRAMES).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        let mut in_planes: [*mut f32; 2] = [live.as_ptr() as *mut f32, live.as_ptr() as *mut f32];
        let mut out_planes: [*mut f32; 2] = [out_left.as_mut_ptr(), out_right.as_mut_ptr()];
        let input = crate::abi::clap_audio_buffer_t {
            data32: in_planes.as_mut_ptr(),
            data64: std::ptr::null_mut(),
            channel_count: 2,
            latency: 0,
            constant_mask: 0,
        };
        let mut output = crate::abi::clap_audio_buffer_t {
            data32: out_planes.as_mut_ptr(),
            data64: std::ptr::null_mut(),
            channel_count: 2,
            latency: 0,
            constant_mask: 0,
        };
        let process = clap_process_t {
            steady_time: block * FRAMES as i64,
            frames_count: FRAMES as u32,
            transport: &mut transport,
            audio_inputs: &input,
            audio_outputs: &mut output,
            audio_inputs_count: 1,
            audio_outputs_count: 1,
            in_events: std::ptr::null(),
            out_events: std::ptr::null(),
        };
        assert_eq!(
            unsafe { plugin_process(ptr, &raw const process) },
            CLAP_PROCESS_CONTINUE
        );
    };

    // 宿主播放 40 块 ≈ 0.4 s（没有捕获，也没有 ARA 文档）。
    for block in 0..40_i64 {
        feed(true, block);
    }
    let playing = reply("get_playback_state");
    assert_eq!(
        playing["value"]["is_playing"], true,
        "宿主在播放必须如实报出：{playing}"
    );
    let position = playing["value"]["position_sec"].as_f64().unwrap_or(-1.0);
    let expected = 39.0 * FRAMES as f64 / 48_000.0;
    assert!(
        (position - expected).abs() < 0.02,
        "播放光标必须跟随宿主位置（期望 {expected:.3}s，实际 {position:.3}s）：{playing}"
    );
    assert_eq!(
        playing["value"]["position_source"], "block",
        "位置应来自音频块通道：{playing}"
    );

    // 宿主停播：播放位必须如实回落，而不是被闩死。
    feed(false, 40);
    assert_eq!(
        reply("get_playback_state")["value"]["is_playing"],
        false,
        "宿主停播必须如实回落"
    );

    unsafe {
        stop_processing(ptr);
        plugin_deactivate(ptr);
    }
    release(&mut plugin, instance);
}

/// **实例级 ARA 扩展必须真的发得出来**。
///
/// 【为什么这条必须存在】entry 级工厂表与实例级扩展是两条独立通路：宿主先按工厂
/// 建文档，再对实例要 `ARACLAP.h` 的插件扩展去 bind。少了后者，宿主拿到的永远是
/// null —— 表现是"工程里有这个插件，但 ARA 一条 region 都不给"，而日志里只有
/// 工厂发现成功的痕迹。这里走与真实宿主同一条 C ABI 路径，钉住"实例确实交出了
/// 扩展表"这一事实。
#[test]
fn an_initialised_instance_exposes_the_ara_plugin_extension() {
    let (mut plugin, instance) = fixture();
    let ptr: *const clap_plugin_t = &raw const plugin;
    let host = crate::abi::clap_host_t {
        clap_version: CLAP_VERSION,
        host_data: std::ptr::null_mut(),
        name: c"probe".as_ptr(),
        vendor: c"probe".as_ptr(),
        url: c"probe".as_ptr(),
        version: c"1".as_ptr(),
        get_extension: None,
        request_restart: None,
        request_process: None,
        request_callback: None,
    };
    unsafe { (*instance).host = &raw const host };
    assert!(unsafe { plugin_init(ptr) });
    let id = c"org.ara-audio.ara.pluginextension/2".as_ptr();
    let extension = unsafe { plugin_get_extension(ptr, id) };
    assert!(
        !extension.is_null(),
        "an initialised instance must expose the ARA plug-in extension"
    );
    // 同一个指针必须稳定：宿主可能反复查询，每次返回新表会让它拿到的回调对不上。
    assert_eq!(
        extension,
        unsafe { plugin_get_extension(ptr, id) },
        "the extension table address must be stable"
    );
    unsafe {
        plugin_deactivate(ptr);
    }
    release(&mut plugin, instance);
}

/// **descriptor 必须声明 `ara:supported`**。
///
/// 【为什么这条必须存在】按 ARACLAP.h 定稿协议发现的宿主只在看到该 feature 时
/// 才去查两级 ARA 扩展。REAPER 的旧草案路径虽然不依赖它，但 descriptor 仍须如实
/// 声明能力，否则定稿宿主会完全跳过 ARA 发现。
///
/// 【为什么不声明 `ara:required`】见模块文档：没有 ARA 的宿主里本插件仍是可用的
/// 普通效果器。`required` 会让那些宿主直接拒绝加载。
#[test]
fn the_descriptor_advertises_ara_support_without_requiring_it() {
    let features = unsafe { std::slice::from_raw_parts(DESCRIPTOR.features, 4) };
    let strings: Vec<&str> = features
        .iter()
        .map(|p| unsafe { CStr::from_ptr(*p) }.to_str().unwrap())
        .collect();
    assert!(
        strings.contains(&"ara:supported"),
        "a host only asks for the ARA extensions when this feature is present: {strings:?}"
    );
    assert!(
        !strings.contains(&"ara:required"),
        "the plug-in stays usable as a plain effect outside ARA hosts"
    );
}
#[test]
fn the_entry_declares_clap_1_1_9() {
    assert_eq!(clap_entry.clap_version, CLAP_VERSION)
}

/// **CLAP 状态机不变量**：宿主停播后仍持续送块时，捕获不得自行收成 take。
///
/// 【为什么钉这条】现场日志里 REAPER 7.85 的 CLAP 通路每次只播约 1 s，随后
/// kPlaying 落 0、transport 位置回到这一遍的起点并持续送静音块；用户看到的就是
/// "捕获时长走到 1 s 又自动终止"。这条用例按现场形状（beats 轴 + 停播后位置回绕 +
/// 静音输入 + 非音频心跳）走一遍，把"停播不结束录制"这个设计意图钉住：
/// 无论现场那次自动收口最终来自上限、预览心跳还是别的路径，状态机本身都不允许
/// 宿主的一次停播把这一遍 promote 掉。
///
/// 【为什么用 beats 轴】REAPER 的 CLAP transport 实测只给 HAS_BEATS_TIMELINE +
/// HAS_TEMPO；只认 seconds 的夹具测的是另一条路。
///
/// 【判据】一次 capture_start 之后，宿主中间的停播/重播都属于同一遍录制：
/// 在用户按 capture_stop 之前，takeCount 必须是 0，且状态保持 armed。
#[test]
fn a_host_pause_does_not_promote_a_one_second_take() {
    let (mut plugin, instance) = fixture();
    let ptr: *const clap_plugin_t = &raw const plugin;
    let host = crate::abi::clap_host_t {
        clap_version: CLAP_VERSION,
        host_data: std::ptr::null_mut(),
        name: c"REAPER".as_ptr(),
        vendor: c"probe".as_ptr(),
        url: c"probe".as_ptr(),
        version: c"1".as_ptr(),
        get_extension: None,
        request_restart: None,
        request_process: None,
        request_callback: None,
    };
    unsafe { (*instance).host = &raw const host };
    assert!(unsafe { plugin_init(ptr) });
    assert!(unsafe { plugin_activate(ptr, 48_000.0, 1, 512) });
    assert!(unsafe { start_processing(ptr) });
    let owner = std::sync::Arc::clone(&unsafe { crate::instance(ptr) }.expect("instance").owner);
    let port =
        hifishifter_plugin::editor::port::EditorPort::new(std::sync::Arc::clone(&owner), "v");
    let reply = |command: &str, args: serde_json::Value| {
        let request = serde_json::json!({ "id": 1, "viewId": "v", "version": 1, "command": command, "args": args });
        port.reply(&request)
    };
    assert_eq!(reply("capture_start", serde_json::Value::Null)["ok"], true);

    let frames = 512_u32;
    let rate = 48_000.0_f64;
    let left: Vec<f32> = vec![0.0_f32; frames as usize];
    let right = left.clone();
    let mut out_left = vec![0.0_f32; frames as usize];
    let mut out_right = vec![0.0_f32; frames as usize];
    let mut block_index = 0_i64;
    let mut feed = |playing: bool, position_frames: i64| {
        // REAPER 给拍轴：music 秒 -> beats = 秒 * tempo/60。
        let seconds = position_frames as f64 / rate;
        let beats = seconds * 120.0 / 60.0;
        let mut transport = crate::abi::clap_event_transport_t {
            header: crate::abi::clap_event_header_t {
                size: std::mem::size_of::<crate::abi::clap_event_transport_t>() as u32,
                time: 0,
                space_id: 0,
                type_: crate::abi::CLAP_EVENT_TRANSPORT,
                flags: 0,
            },
            flags: crate::abi::transport_flags::HAS_BEATS_TIMELINE
                | crate::abi::transport_flags::HAS_TEMPO
                | if playing {
                    crate::abi::transport_flags::IS_PLAYING
                } else {
                    0
                },
            song_pos_beats: (beats * crate::abi::CLAP_BEATTIME_FACTOR).round() as i64,
            song_pos_seconds: 0,
            tempo: 120.0,
            tempo_inc: 0.0,
            loop_start_beats: 0,
            loop_end_beats: 0,
            loop_start_seconds: 0,
            loop_end_seconds: 0,
            bar_start: 0,
            bar_number: 0,
            tsig_num: 4,
            tsig_denom: 4,
        };
        let mut in_planes: [*mut f32; 2] = [left.as_ptr() as *mut f32, right.as_ptr() as *mut f32];
        let mut out_planes: [*mut f32; 2] = [out_left.as_mut_ptr(), out_right.as_mut_ptr()];
        let input = crate::abi::clap_audio_buffer_t {
            data32: in_planes.as_mut_ptr(),
            data64: std::ptr::null_mut(),
            channel_count: 2,
            latency: 0,
            constant_mask: 0,
        };
        let mut output = crate::abi::clap_audio_buffer_t {
            data32: out_planes.as_mut_ptr(),
            data64: std::ptr::null_mut(),
            channel_count: 2,
            latency: 0,
            constant_mask: 0,
        };
        let process = clap_process_t {
            steady_time: block_index * frames as i64,
            frames_count: frames,
            transport: &mut transport,
            audio_inputs: &input,
            audio_outputs: &mut output,
            audio_inputs_count: 1,
            audio_outputs_count: 1,
            in_events: std::ptr::null(),
            out_events: std::ptr::null(),
        };
        block_index += 1;
        assert_eq!(
            unsafe { plugin_process(ptr, &raw const process) },
            CLAP_PROCESS_CONTINUE
        );
    };

    // 播 1 s（约 94 块 @512/48k）。
    for i in 0..94_i64 {
        feed(true, i * frames as i64);
    }
    // 停播后 REAPER 把 transport 位置重置回这一遍的起点，并持续送静音块
    // （现场日志：playing=0 时 raw 从 429264 回到 381648，music 同步回 15.902）。
    let pass_start = 0_i64;
    for _ in 0..470_i64 {
        feed(false, pass_start);
    }
    // 非音频线程心跳：补给线 + 自动 promote 都挂在这里。
    for _ in 0..10 {
        owner.capture().service();
        owner.tick_preview_quiet();
    }

    let status = reply("capture_status", serde_json::Value::Null);
    let take_count = status["value"]["takeCount"].as_u64().unwrap_or(u64::MAX);
    let state = status["value"]["state"].as_str().unwrap_or("?").to_owned();
    assert_eq!(take_count, 0, "宿主停播不得把这一遍收成 take：{status}");
    assert!(
        state == "recording" || state == "standby",
        "停播后仍应保持武装，实际 state={state}：{status}"
    );

    // 用户真正按停止才产生唯一一个 take。
    let stopped = reply("capture_stop", serde_json::Value::Null);
    assert_eq!(stopped["value"]["status"]["takeCount"], 1, "{stopped}");
    unsafe {
        stop_processing(ptr);
        plugin_deactivate(ptr);
    }
    release(&mut plugin, instance);
}

/// **宿主根本没播放时按下捕获，不得开始计时、不得自己收口。**
///
/// 【为什么与上一节并存】上一节钉的是"播过一遍、停播后不 promote"；这一节钉的是
/// 现场报障的正身：capture_start 之后宿主一直是 kPlaying=0（REAPER 停播时仍持续
/// process 固定光标处的静音块）。此前 note_stream_geometry 在 capture_start 重置
/// 流几何后的**第一块**上无条件伪造一个起播上升沿，打开 1 秒有界起点窗口 ⇒ 静音
/// 块被逐块记账，界面上"计时走到 1 s 就自动停"，take 里 first_signal_at=none。
/// 修复后即时给出 kPlaying 的宿主（REAPER）一律以它为准：停播块 transport_active
/// 恒为假，capturedFrames 必须一直是 0，用户按停止之前 takeCount 必须是 0。
#[test]
fn a_stopped_host_never_starts_capture_counting() {
    let (mut plugin, instance) = fixture();
    let ptr: *const clap_plugin_t = &raw const plugin;
    let host = crate::abi::clap_host_t {
        clap_version: CLAP_VERSION,
        host_data: std::ptr::null_mut(),
        name: c"REAPER".as_ptr(),
        vendor: c"probe".as_ptr(),
        url: c"probe".as_ptr(),
        version: c"1".as_ptr(),
        get_extension: None,
        request_restart: None,
        request_process: None,
        request_callback: None,
    };
    unsafe { (*instance).host = &raw const host };
    assert!(unsafe { plugin_init(ptr) });
    assert!(unsafe { plugin_activate(ptr, 48_000.0, 1, 512) });
    assert!(unsafe { start_processing(ptr) });
    let owner = std::sync::Arc::clone(&unsafe { crate::instance(ptr) }.expect("instance").owner);
    let port =
        hifishifter_plugin::editor::port::EditorPort::new(std::sync::Arc::clone(&owner), "v");
    let reply = |command: &str, args: serde_json::Value| {
        let request = serde_json::json!({ "id": 1, "viewId": "v", "version": 1, "command": command, "args": args });
        port.reply(&request)
    };
    assert_eq!(reply("capture_start", serde_json::Value::Null)["ok"], true);

    let frames = 512_u32;
    let rate = 48_000.0_f64;
    let silent: Vec<f32> = vec![0.0_f32; frames as usize];
    let mut out_left = vec![0.0_f32; frames as usize];
    let mut out_right = vec![0.0_f32; frames as usize];
    let mut block_index = 0_i64;
    let mut feed = |playing: bool, position_frames: i64, live: &[f32]| {
        let seconds = position_frames as f64 / rate;
        let beats = seconds * 120.0 / 60.0;
        let mut transport = crate::abi::clap_event_transport_t {
            header: crate::abi::clap_event_header_t {
                size: std::mem::size_of::<crate::abi::clap_event_transport_t>() as u32,
                time: 0,
                space_id: 0,
                type_: crate::abi::CLAP_EVENT_TRANSPORT,
                flags: 0,
            },
            flags: crate::abi::transport_flags::HAS_BEATS_TIMELINE
                | crate::abi::transport_flags::HAS_TEMPO
                | if playing {
                    crate::abi::transport_flags::IS_PLAYING
                } else {
                    0
                },
            song_pos_beats: (beats * crate::abi::CLAP_BEATTIME_FACTOR).round() as i64,
            song_pos_seconds: 0,
            tempo: 120.0,
            tempo_inc: 0.0,
            loop_start_beats: 0,
            loop_end_beats: 0,
            loop_start_seconds: 0,
            loop_end_seconds: 0,
            bar_start: 0,
            bar_number: 0,
            tsig_num: 4,
            tsig_denom: 4,
        };
        let mut in_planes: [*mut f32; 2] = [live.as_ptr() as *mut f32, live.as_ptr() as *mut f32];
        let mut out_planes: [*mut f32; 2] = [out_left.as_mut_ptr(), out_right.as_mut_ptr()];
        let input = crate::abi::clap_audio_buffer_t {
            data32: in_planes.as_mut_ptr(),
            data64: std::ptr::null_mut(),
            channel_count: 2,
            latency: 0,
            constant_mask: 0,
        };
        let mut output = crate::abi::clap_audio_buffer_t {
            data32: out_planes.as_mut_ptr(),
            data64: std::ptr::null_mut(),
            channel_count: 2,
            latency: 0,
            constant_mask: 0,
        };
        let process = clap_process_t {
            steady_time: block_index * frames as i64,
            frames_count: frames,
            transport: &mut transport,
            audio_inputs: &input,
            audio_outputs: &mut output,
            audio_inputs_count: 1,
            audio_outputs_count: 1,
            in_events: std::ptr::null(),
            out_events: std::ptr::null(),
        };
        block_index += 1;
        assert_eq!(
            unsafe { plugin_process(ptr, &raw const process) },
            CLAP_PROCESS_CONTINUE
        );
    };

    // 宿主一直停播：持续送固定光标处的静音块（远超旧实现那 1 秒窗口）。
    for _ in 0..400_i64 {
        feed(false, 381_648, &silent);
    }
    for _ in 0..10 {
        owner.capture().service();
        owner.tick_preview_quiet();
    }

    let status = reply("capture_status", serde_json::Value::Null);
    assert_eq!(
        status["value"]["takeCount"].as_u64().unwrap_or(u64::MAX),
        0,
        "停播期间不得产生任何 take：{status}"
    );
    assert!(
        status["value"]["recording"].is_null(),
        "宿主没播放 ⇒ 仍是待命，根本不该有录制读数（计时必须停在 0）：{status}"
    );
    assert_eq!(
        status["value"]["state"].as_str().unwrap_or("?"),
        "standby",
        "停播时状态必须是待命而不是 recording：{status}"
    );

    // 用户真正按播放：这一遍才开始积累素材。
    let live: Vec<f32> = (0..frames as usize)
        .map(|i| (i as f32 / 64.0).sin() * 0.25)
        .collect();
    for i in 0..94_i64 {
        feed(true, 381_648 + i * frames as i64, &live);
    }
    // 用户按停止 ⇒ 唯一一个 take，且带真实内容。
    let stopped = reply("capture_stop", serde_json::Value::Null);
    assert_eq!(stopped["value"]["status"]["takeCount"], 1, "{stopped}");
    unsafe {
        stop_processing(ptr);
        plugin_deactivate(ptr);
    }
    release(&mut plugin, instance);
}

/// **`clap.render.set(OFFLINE)` 必须真的走到共享 setup 序列。**
///
/// 【为什么这条必须存在】`clap.render.set` 是 CLAP 里"宿主声明这一段要离线渲染"
/// 的唯一时刻，等价于 VST3 的 `setupProcessing(mode=2)`。它此前只记了一个布尔量：
/// 进程模式恒为 0 ⇒ `offline_pass_active` 恒假 ⇒ 离线准备不要求用户曲线 ⇒
/// bounce 产物里是没处理的声音（正是 `capture_render_input` 文档里那条失败）。
#[test]
fn an_offline_render_mode_runs_the_shared_setup_sequence() {
    let (mut plugin, instance) = fixture();
    let ptr: *const clap_plugin_t = &raw const plugin;
    let host = crate::abi::clap_host_t {
        clap_version: CLAP_VERSION,
        host_data: std::ptr::null_mut(),
        name: c"probe".as_ptr(),
        vendor: c"probe".as_ptr(),
        url: c"probe".as_ptr(),
        version: c"1".as_ptr(),
        get_extension: None,
        request_restart: None,
        request_process: None,
        request_callback: None,
    };
    unsafe { (*instance).host = &raw const host };
    assert!(unsafe { plugin_init(ptr) });
    assert!(unsafe { plugin_activate(ptr, 48_000.0, 1, 512) });
    let owner = unsafe { &(*instance).owner };
    assert_eq!(owner.setup_process_mode(), 0, "实时激活必须是实时模式");
    // SAFETY: 本实例已 init + activate；`clap.render.set` 允许在任何时候调用。
    let set = RENDER_EXT.set.expect("clap.render.set must be exported");
    assert!(unsafe { set(ptr, crate::abi::CLAP_RENDER_OFFLINE) });
    assert_eq!(
        owner.setup_process_mode(),
        2,
        "离线模式必须落进共享的 setup 序列（与 VST3 的 setupProcessing(mode=2) 同一条）"
    );
    assert!(
        owner.capture().project_rate() > 0.0,
        "采样率必须由同一次 setup 落定"
    );
    unsafe {
        stop_processing(ptr);
        plugin_deactivate(ptr);
    }
    release(&mut plugin, instance);
}

/// **64-bit 块必须被记成"不支持的精度"。**
///
/// 【为什么这条必须存在】"静音"在界面上必须能说清原因（`CaptureStore::unsupported_precision`）。
/// VST3 在 process 入口记这个读数，CLAP 此前从不记 —— 于是 CLAP 会话里
/// 那个位永远是"32-bit"，用户只看到"没有声音"而没有任何原因。
#[test]
fn a_sixty_four_bit_block_is_recorded_as_unsupported_precision() {
    let (mut plugin, instance) = fixture();
    let ptr: *const clap_plugin_t = &raw const plugin;
    let host = crate::abi::clap_host_t {
        clap_version: CLAP_VERSION,
        host_data: std::ptr::null_mut(),
        name: c"probe".as_ptr(),
        vendor: c"probe".as_ptr(),
        url: c"probe".as_ptr(),
        version: c"1".as_ptr(),
        get_extension: None,
        request_restart: None,
        request_process: None,
        request_callback: None,
    };
    unsafe { (*instance).host = &raw const host };
    assert!(unsafe { plugin_init(ptr) });
    assert!(unsafe { plugin_activate(ptr, 48_000.0, 1, 512) });
    assert!(unsafe { start_processing(ptr) });
    let mut left = vec![1.0_f64; 4];
    let mut planes = [left.as_mut_ptr()];
    let buffer = crate::abi::clap_audio_buffer_t {
        data32: std::ptr::null_mut(),
        data64: planes.as_mut_ptr(),
        channel_count: 1,
        latency: 0,
        constant_mask: 0,
    };
    let process = clap_process_t {
        steady_time: 0,
        frames_count: 4,
        transport: std::ptr::null(),
        audio_inputs: &buffer,
        audio_outputs: &buffer as *const _ as *mut _,
        audio_inputs_count: 1,
        audio_outputs_count: 1,
        in_events: std::ptr::null(),
        out_events: std::ptr::null(),
    };
    assert_eq!(
        unsafe { plugin_process(ptr, &raw const process) },
        CLAP_PROCESS_CONTINUE,
        "64-bit 宽度必须静音但在场，而不是让宿主把插件踢出链路"
    );
    assert_eq!(left, vec![0.0; 4], "64-bit 输出必须被清零");
    assert!(
        unsafe { (*instance).owner.capture().precision_unsupported() },
        "精度必须记账，否则界面无法解释为什么是静音"
    );
    unsafe {
        stop_processing(ptr);
        plugin_deactivate(ptr);
    }
    release(&mut plugin, instance);
}

/// **读不出来的存档必须把恢复状态标成失败。**
///
/// 【为什么这条必须存在】`restore_state` 失败时只写一行日志，界面与诊断包都不知道
/// 参数没读回来 —— 用户看到的是"参数没了，日志里一行错都没有"。VST3 在
/// `IComponent::setState` 里调 `note_restore_failed`，CLAP 此前不调。
#[test]
fn an_unreadable_payload_marks_the_restore_as_failed() {
    struct Cursor {
        data: Vec<u8>,
        at: usize,
    }
    unsafe extern "C" fn read_cursor(
        stream: *const crate::state::clap_istream_t,
        buffer: *mut std::ffi::c_void,
        size: u64,
    ) -> i64 {
        // SAFETY: ctx 由调用方指向本帧内的 Cursor。
        let cursor = unsafe { &mut *(*stream).ctx.cast::<Cursor>() };
        let remaining = cursor.data.len().saturating_sub(cursor.at);
        if remaining == 0 {
            return 0;
        }
        let count = (size as usize).min(remaining);
        // SAFETY: buffer 至少可写 count 字节（宿主契约）。
        unsafe {
            std::ptr::copy_nonoverlapping(
                cursor.data.as_ptr().add(cursor.at),
                buffer.cast::<u8>(),
                count,
            )
        };
        cursor.at += count;
        count as i64
    }
    let (mut plugin, instance) = fixture();
    let ptr: *const clap_plugin_t = &raw const plugin;
    let mut cursor = Cursor {
        data: b"this is not a component state".to_vec(),
        at: 0,
    };
    let stream = crate::state::clap_istream_t {
        ctx: (&raw mut cursor).cast(),
        read: Some(read_cursor),
    };
    assert!(
        unsafe { crate::state::STATE_EXT.load.expect("clap.state.load")(ptr, &raw const stream) },
        "读不出来的存档不能让宿主认为整份工程加载失败"
    );
    assert_eq!(
        unsafe { (*instance).owner.restore_status_name() },
        "failed",
        "失败必须可见：界面据此报 restore_unresolved"
    );
    release(&mut plugin, instance);
}

/// **没有 `clap.timer-support` 的宿主必须被 `request_callback` 驱动起来。**
///
/// 【为什么这条必须存在】`clap_plugin.on_main_thread` 只有被请求之后才会被宿主
/// 调用。没有 timer-support 时若一次都不请求，`host_main_thread_tick` 在那类宿主
/// 上一个环节都不跑 —— 而它们恰好是"播放头不跟随、工程不标脏"最容易出现的地方。
/// 这条用例钉住"先要一次、每次回调再要下一次"的自挂节拍。
#[test]
fn a_host_without_timer_support_is_driven_by_request_callback() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C" fn count(_host: *const clap_host_t) {
        CALLS.fetch_add(1, Ordering::SeqCst);
    }
    let (mut plugin, instance) = fixture();
    let ptr: *const clap_plugin_t = &raw const plugin;
    // `get_extension: None` ⇒ 宿主没有 clap.timer-support（也没有 clap.log）。
    let host = crate::abi::clap_host_t {
        clap_version: CLAP_VERSION,
        host_data: std::ptr::null_mut(),
        name: c"probe".as_ptr(),
        vendor: c"probe".as_ptr(),
        url: c"probe".as_ptr(),
        version: c"1".as_ptr(),
        get_extension: None,
        request_restart: None,
        request_process: None,
        request_callback: Some(count),
    };
    unsafe { (*instance).host = &raw const host };
    let before = CALLS.load(Ordering::SeqCst);
    assert!(unsafe { plugin_init(ptr) });
    assert_eq!(
        CALLS.load(Ordering::SeqCst),
        before + 1,
        "没有 timer-support 时必须先向宿主要一次主线程回调"
    );
    unsafe { on_main_thread(ptr) };
    assert_eq!(
        CALLS.load(Ordering::SeqCst),
        before + 2,
        "每次 on_main_thread 结束都要再要一次，否则节拍只来一次"
    );
    release(&mut plugin, instance);
}
