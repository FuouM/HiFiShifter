use super::*;
use std::sync::atomic::AtomicBool;

/// Builds an instance record shaped exactly like the host's, to run lifecycle callbacks directly.
/// The returned `clap_plugin_t` stays on the stack; release the `Instance` manually before the
/// test ends.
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

// Same technique as VST3's `realtime_tests.rs`: a counting logger that never writes to disk;
// inside the "audio thread callback" window `plugin_process` must log nothing. The two refusals
// in `plugin_process_body` and the outer panic path may only write atomics.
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

/// Installs the observing logger once; concurrent cases are isolated by thread-local flags.
fn install_observing_logger() {
    static LOGGER: ObservingLogger = ObservingLogger;
    let _ = log::set_logger(&LOGGER);
    log::set_max_level(log::LevelFilter::Info);
}

/// A panic is caught by the outer catch_unwind: shared panic count +1, error code returned, no
/// log. Pins the B2 regression: wrapping guard_ffi inside would keep the count at 0.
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
    // The panic bypassed the body's normal return: the RAII guard must have cleared the
    // in_process flag (the old code left it true and refused every later block).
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
    // activate without init must be refused.
    assert!(!unsafe { plugin_activate(ptr, 48_000.0, 1, 512) });
    // A fake host lets init pass (log_host::install safely skips a null extension).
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
    // Per-block refusals only write atomic counters, no file-log lock (VST3 logs nothing here).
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

/// **An ARA instance without a bound document must pass the host audio through unchanged.**
/// The shared render path (`ExtensionOwner::process_audio`) concludes "pass through" without a
/// document, not silence. Asserts both that the instance has a binder (else only the fallback
/// path is tested) and that the output equals the input sample by sample.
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
/// **End-to-end acceptance**: host plays -> page captures -> records -> stops -> a clip appears
/// on the timeline. Wiring errors (`process` not feeding capture, page commands on the wrong
/// instance, wrong reply shape) only show when the whole chain runs: C ABI process callback +
/// `protocol::reply`, the same path as the real editor.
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

    // Go through the view port: editing commands have one implementation (`EditorPort` ->
    // session / capture commands).
    let port = hifishifter_plugin::editor::port::EditorPort::new(
        std::sync::Arc::clone(&unsafe { crate::instance(ptr) }.expect("instance").owner),
        "v",
    );
    let reply = |command: &str, args: serde_json::Value| {
        let request = serde_json::json!({ "id": 1, "viewId": "v", "version": 1, "command": command, "args": args });
        port.reply(&request)
    };

    // The page can read "can record" before the user presses a key.
    assert_eq!(
        reply("capture_status", serde_json::Value::Null)["value"]["canCapture"],
        true
    );
    assert_eq!(reply("capture_start", serde_json::Value::Null)["ok"], true);

    // Host plays: 480 frames per block, position advancing by block length.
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
    // The cursor follows the host: 40 blocks × 480 frames = 0.4 s.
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
    // The timeline version must advance, or the editor never refetches ("no clips").
    let apply = reply("plugin_get_apply_state", serde_json::Value::Null);
    assert_eq!(apply["value"]["mode"], "capture", "{apply}");
    // host_version, not generation: the frontend decides refetching from host_version
    // (`pluginApplyStore.poll`); generation only counts render phases.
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

/// **In the non-ARA (Capture) form, plain playback must drive the playback cursor too.** The host
/// sampling channel (`ExtensionOwner::observe_transport`) was once never called from the CLAP
/// `process` path, so the cursor followed during capture but not during normal playback. This
/// case deliberately does **not** call capture_start: it proves "a position exists without
/// capture".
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

    // Initially no host block: position 0, not playing.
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

    // The host plays 40 blocks ≈ 0.4 s (no capture, no ARA document).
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

    // The host stops: the play position must fall back truthfully, not stay latched.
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

/// **The instance-level ARA extension must really be handed out.** The entry-level factory table
/// and the instance-level extension are independent paths; without the latter the host gets null
/// ("the plugin is in the project but ARA gives no region"). Runs the same C ABI path as a real
/// host.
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
    // The pointer must be stable: the host may query repeatedly.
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

/// **The descriptor must declare `ara:supported`**: finalised-protocol hosts query the two ARA
/// extension levels only after seeing the feature. `ara:required` is not declared (see the
/// module docs).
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

/// **CLAP state-machine invariant**: when the host stops playing but keeps sending blocks,
/// capture must not promote itself into a take. Field shape (REAPER 7.85): playback of about 1 s,
/// then kPlaying drops to 0 and the transport position wraps to the start of the pass while
/// silent blocks continue, which the user saw as "capture stops at 1 s". The case replays it on
/// the beats axis (REAPER's CLAP transport gives only HAS_BEATS_TIMELINE + HAS_TEMPO) with
/// silent input and a non-audio heartbeat. Criterion: until the user presses capture_stop,
/// takeCount must be 0 and the state stays armed.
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
        // REAPER gives the beat axis: music seconds -> beats = seconds * tempo/60.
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

    // Play 1 s (about 94 blocks @512/48k).
    for i in 0..94_i64 {
        feed(true, i * frames as i64);
    }
    // After stopping, REAPER resets the transport position to the pass start and keeps sending
    // silent blocks (field log: with playing=0, raw returns from 429264 to 381648, music to
    // 15.902).
    let pass_start = 0_i64;
    for _ in 0..470_i64 {
        feed(false, pass_start);
    }
    // Non-audio-thread heartbeat: the supply line and automatic promote hang here.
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

    // Only the user's real stop produces the single take.
    let stopped = reply("capture_stop", serde_json::Value::Null);
    assert_eq!(stopped["value"]["status"]["takeCount"], 1, "{stopped}");
    unsafe {
        stop_processing(ptr);
        plugin_deactivate(ptr);
    }
    release(&mut plugin, instance);
}

/// **Pressing capture while the host never plays must not start timing or close itself.** In the
/// field the host stayed at kPlaying=0 (REAPER keeps processing silent blocks at a fixed cursor);
/// `note_stream_geometry` used to fake a play-start rising edge on the first block after
/// capture_start, opening a 1 s bounded-start window. Now, for hosts that report kPlaying
/// immediately (REAPER), it is authoritative: transport_active stays false, capturedFrames stays
/// 0 and takeCount is 0 until the user stops.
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

    // The host stays stopped: silent blocks at a fixed cursor (far beyond the old 1 s window).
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

    // The user really presses play: only now does the pass accumulate material.
    let live: Vec<f32> = (0..frames as usize)
        .map(|i| (i as f32 / 64.0).sin() * 0.25)
        .collect();
    for i in 0..94_i64 {
        feed(true, 381_648 + i * frames as i64, &live);
    }
    // The user stops => exactly one take, with real content.
    let stopped = reply("capture_stop", serde_json::Value::Null);
    assert_eq!(stopped["value"]["status"]["takeCount"], 1, "{stopped}");
    unsafe {
        stop_processing(ptr);
        plugin_deactivate(ptr);
    }
    release(&mut plugin, instance);
}

/// **`clap.render.set(OFFLINE)` must really reach the shared setup sequence.** It is the only
/// moment a CLAP host declares offline rendering (equivalent to VST3's `setupProcessing(mode=2)`);
/// it used to record only a boolean, so `offline_pass_active` stayed false, offline preparation
/// did not require the user curve, and the bounce contained unprocessed sound.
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
    // SAFETY: this instance is init + activated; `clap.render.set` may be called at any time.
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

/// **A 64-bit block must be recorded as "unsupported precision"**, so the UI can explain the
/// silence (`CaptureStore::unsupported_precision`); VST3 records it at the process entry, CLAP
/// used to never record it.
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

/// **An unreadable save must mark the restore state as failed.** `restore_state` used to log one
/// line only, so the UI and diagnostics did not know the parameters were not read back; VST3
/// calls `note_restore_failed` in `IComponent::setState`, CLAP used not to.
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
        // SAFETY: ctx points at a Cursor in the caller's frame.
        let cursor = unsafe { &mut *(*stream).ctx.cast::<Cursor>() };
        let remaining = cursor.data.len().saturating_sub(cursor.at);
        if remaining == 0 {
            return 0;
        }
        let count = (size as usize).min(remaining);
        // SAFETY: buffer is writable for at least count bytes (host contract).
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

/// **A host without `clap.timer-support` must be driven through `request_callback`.**
/// `on_main_thread` is only called after a request, so without any request `host_main_thread_tick`
/// never runs on such hosts. Pins the self-hanging tick: ask once, then ask again per callback.
#[test]
fn a_host_without_timer_support_is_driven_by_request_callback() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C" fn count(_host: *const clap_host_t) {
        CALLS.fetch_add(1, Ordering::SeqCst);
    }
    let (mut plugin, instance) = fixture();
    let ptr: *const clap_plugin_t = &raw const plugin;
    // `get_extension: None` => the host has neither clap.timer-support nor clap.log.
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
