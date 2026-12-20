//! Capture 通路经真实 `process` 入口的端到端测试（从 `audio_boundary_tests` 纯搬出）。

use super::*;

/// **Capture 通路的端到端**：宿主播放中的音频按 `projectTimeSamples` 录进插件时间轴。
///
/// 【为什么值得一条走真实 `process` 的用例】`capture::` 自己的用例测的是机制，
/// 而这条测的是**接线**：输入总线怎么读、`ProcessContext` 怎么被用、输出走哪条路。
/// 接线错了（例如把输入当成输出、或用了 `context.sample_rate` 而不是声明率）
/// 机制测试全绿也发现不了。
#[test]
fn the_capture_path_records_the_host_playback_at_its_project_positions() {
    let mut processor = Processor::create().unwrap();
    // 【为什么先取裸指针】`process` 需要 `*mut Processor`，而 owner 要从同一个对象里
    // 借出来。经由裸指针取 owner 之后两者不再互相借，调用点保持原样。
    let raw = (&mut *processor) as *mut Processor;
    // SAFETY: processor 在本次用例期间存活；extension_owner 是它的字段。
    let owner = unsafe { &(*raw).extension_owner };
    // 过了宽限期仍未绑定 ⇒ 本实例是 Capture 形态。
    owner.note_binding_window_closed_without_ara();
    assert_eq!(
        owner.mode(),
        hifishifter_plugin::render::extension::InstanceMode::Capture,
        "未绑定 ARA 的实例必须被判成 Capture，否则下面这条通路根本不会被走到"
    );
    owner.set_setup_sample_rate(48_000.0);
    owner
        .capture()
        .start()
        .expect("48 kHz 已声明，可以开始录制");

    let block_frames = 8_usize;
    let source: &'static mut [f32] = Box::leak(vec![0.5_f32; block_frames].into_boxed_slice());
    // 首个 process 块承担一次性惰性初始化（macOS 上实测为 1 次 alloc/dealloc，
    // Linux/Windows 为 0）。把测量窗放到它之后，判的才是「稳态音频线程不分配」
    // 这条不变量，而不是平台分配器首次触碰的时机。
    for block in 0..4_i64 {
        let mut input_planes = [source.as_mut_ptr(), source.as_mut_ptr()];
        let mut input = AudioBusBuffers {
            num_channels: 2,
            silence_flags: 0,
            channel_buffers: input_planes.as_mut_ptr(),
        };
        let mut left = [0.0_f32; 8];
        let mut right = [0.0_f32; 8];
        let mut output_planes = [left.as_mut_ptr(), right.as_mut_ptr()];
        let mut output = AudioBusBuffers {
            num_channels: 2,
            silence_flags: 3,
            channel_buffers: output_planes.as_mut_ptr(),
        };
        let mut context = hifishifter_plugin::audio_abi::ProcessContext {
            // kPlaying 必须置位：停播时宿主仍在 process 固定光标位置。
            state: 1 << 1,
            sample_rate: 48_000.0,
            project_time_samples: block * block_frames as i64,
            ..Default::default()
        };
        let mut data = ProcessData {
            process_mode: 0,
            num_samples: block_frames as i32,
            num_inputs: 1,
            num_outputs: 1,
            inputs: &raw mut input,
            outputs: &raw mut output,
            process_context: &raw mut context,
            ..Default::default()
        };
        let allocations = if block == 0 {
            // Warm-up: 让一次性初始化在测量窗外完成。
            let result = unsafe { (AUDIO_VTBL.process)(audio_ptr(raw), (&raw mut data).cast()) };
            assert_eq!(result, K_RESULT_OK);
            0
        } else {
            hifishifter_plugin::test_support::begin();
            let result = unsafe { (AUDIO_VTBL.process)(audio_ptr(raw), (&raw mut data).cast()) };
            let allocations = hifishifter_plugin::test_support::end();
            assert_eq!(result, K_RESULT_OK);
            allocations
        };
        // 录制中必须直通（默认监视）：用户要能听到宿主原声，而不是自己的旧快照。
        assert_eq!(allocations, 0, "录制路径不得在音频线程上分配");
        assert_eq!(
            left, [0.5_f32; 8],
            "录制中必须把宿主输入原样送出去（monitor 默认开）"
        );
        assert_eq!(right, [0.5_f32; 8]);
    }

    let take = owner.capture().stop().expect("应当产生一个 take");
    let (timeline, regions, sources) = owner.capture().render_input().expect("有素材");
    assert_eq!(timeline.clips.len(), 1, "四个连续块应合成一个片段");
    assert_eq!(regions.len(), 1);
    assert_eq!(sources.len(), 1);
    let clip = &timeline.clips[0];
    // 32 帧 @ 48 kHz = 0.000667 秒，起点是工程位置 0。
    assert!(clip.start_sec.abs() < 1e-12);
    assert!((clip.length_sec - 32.0 / 48_000.0).abs() < 1e-12);
    assert_eq!(owner.capture().status().active_take, Some(take));
}

/// **in-place 宿主下录制必须拿到宿主的音频**（而不是我们自己写下的静音掩码）。
///
/// 【为什么这是"录出来是噪音/静音"的回归测试】`silence_flags` 写在总线结构里，而宿主
/// 可以合法地把同一个结构同时当输入和输出。此前 `clear_outputs` 会往里写"全静音"，
/// 于是**下一块**的捕获把它读成"宿主没给输入"：插件自己把自己录成了静音。
#[test]
fn in_place_buffers_still_capture_the_host_audio() {
    let mut processor = Processor::create().unwrap();
    let raw = (&mut *processor) as *mut Processor;
    // SAFETY: processor 在本次用例期间存活。
    let owner = unsafe { &(*raw).extension_owner };
    owner.note_binding_window_closed_without_ara();
    owner.set_setup_sample_rate(48_000.0);
    owner.capture().start().expect("48 kHz 已声明");

    let frames = 16_usize;
    let source: &'static mut [f32] = Box::leak(vec![0.3_f32; frames].into_boxed_slice());
    for block in 0..3_i64 {
        let mut planes = [source.as_mut_ptr(), source.as_mut_ptr()];
        let mut bus = AudioBusBuffers {
            num_channels: 2,
            silence_flags: 0,
            channel_buffers: planes.as_mut_ptr(),
        };
        let mut context = hifishifter_plugin::audio_abi::ProcessContext {
            state: 1 << 1,
            sample_rate: 48_000.0,
            project_time_samples: block * frames as i64,
            ..Default::default()
        };
        let mut data = ProcessData {
            process_mode: 0,
            num_samples: frames as i32,
            num_inputs: 1,
            num_outputs: 1,
            // in-place：输入与输出是同一个结构（也就同一份掩码）。
            inputs: &raw mut bus,
            outputs: &raw mut bus,
            process_context: &raw mut context,
            ..Default::default()
        };
        assert_eq!(
            unsafe { (AUDIO_VTBL.process)(audio_ptr(raw), (&raw mut data).cast()) },
            K_RESULT_OK
        );
        assert_eq!(bus.silence_flags, 0, "in-place 时不能写下自己的静音掩码");
    }
    owner.capture().stop().expect("应当产生一个 take");
    let (_, _, sources) = owner.capture().render_input().expect("有素材");
    let plane = sources
        .values()
        .next()
        .and_then(|pcm| pcm.planes.first())
        .expect("至少要有一条平面");
    assert!(
        plane.iter().all(|sample| (*sample - 0.3).abs() < 1e-6),
        "录下来的必须是宿主的样本（in-place 下也不能变成零），实际首样本 {:?}",
        plane.first()
    );
}

/// **宿主把同一个缓冲同时当输入和输出（in-place）时，直通必须仍然出声。**
///
/// 【为什么这是「一点输出也没有」的回归测试】`process` 此前无条件**先清输出**，而 in-place
/// 宿主下那等于把**输入**一起抹掉：直通随后读到的全是零，用户听到的是"插件在链路里、
/// 却一点声音都没有"。这是宿主**合法**的做法（同一个缓冲两用是 SDK 明说的），
/// 所以插件必须自己守住"读之前不许清"。
#[test]
fn in_place_buffers_still_pass_the_host_audio_through() {
    let mut processor = Processor::create().unwrap();
    let raw = (&mut *processor) as *mut Processor;
    // SAFETY: processor 在本次用例期间存活。
    let owner = unsafe { &(*raw).extension_owner };
    owner.note_binding_window_closed_without_ara();
    owner.set_setup_sample_rate(48_000.0);

    let mut plane_left = [0.3_f32; 8];
    let mut plane_right = [0.6_f32; 8];
    let mut planes = [plane_left.as_mut_ptr(), plane_right.as_mut_ptr()];
    let mut bus = AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: planes.as_mut_ptr(),
    };
    let mut context = hifishifter_plugin::audio_abi::ProcessContext {
        state: 1 << 1,
        sample_rate: 48_000.0,
        project_time_samples: 0,
        ..Default::default()
    };
    let mut data = ProcessData {
        process_mode: 0,
        num_samples: 8,
        num_inputs: 1,
        num_outputs: 1,
        // 【同一个缓冲】这就是 in-place：输入与输出共用一份内存。
        inputs: &raw mut bus,
        outputs: &raw mut bus,
        process_context: &raw mut context,
        ..Default::default()
    };
    assert_eq!(
        unsafe { (AUDIO_VTBL.process)(audio_ptr(raw), (&raw mut data).cast()) },
        K_RESULT_OK
    );
    assert_eq!(
        plane_left, [0.3_f32; 8],
        "in-place 时输入必须原样留在缓冲里"
    );
    assert_eq!(plane_right, [0.6_f32; 8]);
}

/// **输入总线的 `silence_flags` 不是"没有输入"** —— 样本才是事实。
///
/// 【为什么这是"全静音"的回归测试】此前捕获与直通都把置位当成"这个声道没有输入"，
/// 于是把该位当作"未初始化/不关心"的宿主会让插件**录制与输出全静音**，而它其实一直在
/// 喂音频。用户报障的现象（录制与输出都全为静音、宿主里明明有音频）正是这个形状。
#[test]
fn a_silence_flagged_input_bus_is_still_captured_and_passed_through() {
    let mut processor = Processor::create().unwrap();
    let raw = (&mut *processor) as *mut Processor;
    // SAFETY: processor 在本次用例期间存活。
    let owner = unsafe { &(*raw).extension_owner };
    owner.note_binding_window_closed_without_ara();
    owner.set_setup_sample_rate(48_000.0);
    owner.capture().start().expect("48 kHz 已声明");

    let frames = 16_usize;
    let source: &'static mut [f32] = Box::leak(vec![0.25_f32; frames].into_boxed_slice());
    let mut input_planes = [source.as_mut_ptr(), source.as_mut_ptr()];
    let mut input = AudioBusBuffers {
        num_channels: 2,
        // 宿主声称"这两个声道全是零"，但缓冲里其实是真实音频。
        silence_flags: 3,
        channel_buffers: input_planes.as_mut_ptr(),
    };
    let mut left = [0.0_f32; 16];
    let mut right = [0.0_f32; 16];
    let mut output_planes = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut output = AudioBusBuffers {
        num_channels: 2,
        silence_flags: 3,
        channel_buffers: output_planes.as_mut_ptr(),
    };
    let mut context = hifishifter_plugin::audio_abi::ProcessContext {
        state: 1 << 1,
        sample_rate: 48_000.0,
        project_time_samples: 0,
        ..Default::default()
    };
    let mut data = ProcessData {
        process_mode: 0,
        num_samples: frames as i32,
        num_inputs: 1,
        num_outputs: 1,
        inputs: &raw mut input,
        outputs: &raw mut output,
        process_context: &raw mut context,
        ..Default::default()
    };
    assert_eq!(
        unsafe { (AUDIO_VTBL.process)(audio_ptr(raw), (&raw mut data).cast()) },
        K_RESULT_OK
    );
    assert_eq!(left, [0.25_f32; 16], "录制中必须把宿主输入原样送出去");
    assert_eq!(right, [0.25_f32; 16]);
    assert_eq!(output.silence_flags, 0, "有非零输出就不该报静音");

    owner.capture().stop().expect("应当产生一个 take");
    let (timeline, _, _) = owner.capture().render_input().expect("有素材");
    assert_eq!(timeline.clips.len(), 1, "被标成静音的输入也必须录进时间轴");
}

/// **捕获不依赖输出总线**：`num_outputs == 0` 时也要录到音频。
///
/// 【为什么这是回归测试】观察与捕获此前挂在 `process` 的 `num_outputs == 0` 早退**之后**，
/// 于是"宿主没接我们的输出"这一个与录制无关的事实会让插件既录不到东西，
/// 又让 `sawContext` 永不置位（界面上的录制键一直是灰的）。
#[test]
fn capture_happens_even_when_the_host_supplies_no_output_bus() {
    let mut processor = Processor::create().unwrap();
    let raw = (&mut *processor) as *mut Processor;
    // SAFETY: processor 在本次用例期间存活。
    let owner = unsafe { &(*raw).extension_owner };
    owner.note_binding_window_closed_without_ara();
    owner.set_setup_sample_rate(48_000.0);
    owner.capture().start().expect("48 kHz 已声明");

    let frames = 16_usize;
    let source: &'static mut [f32] = Box::leak(vec![0.4_f32; frames].into_boxed_slice());
    let mut input_planes = [source.as_mut_ptr(), source.as_mut_ptr()];
    let mut input = AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: input_planes.as_mut_ptr(),
    };
    let mut context = hifishifter_plugin::audio_abi::ProcessContext {
        state: 1 << 1,
        sample_rate: 48_000.0,
        project_time_samples: 0,
        ..Default::default()
    };
    let mut data = ProcessData {
        process_mode: 0,
        num_samples: frames as i32,
        num_inputs: 1,
        num_outputs: 0,
        inputs: &raw mut input,
        process_context: &raw mut context,
        ..Default::default()
    };
    assert_eq!(
        unsafe { (AUDIO_VTBL.process)(audio_ptr(raw), (&raw mut data).cast()) },
        K_RESULT_OK
    );
    let status = owner.capture().status();
    assert!(
        status.saw_context,
        "有工程位置就必须记下来，否则录制键永远是灰的"
    );
    assert!(status.saw_input, "有输入总线就必须记下来");
    owner.capture().stop().expect("应当产生一个 take");
    assert_eq!(
        owner
            .capture()
            .render_input()
            .map(|(t, _, _)| t.clips.len()),
        Some(1),
        "没有输出总线也必须录到音频"
    );
}

/// 未录制时 Capture 通路必须**完全不介入**：既不写输出，也不碰任何状态。
///
/// 【为什么这条是契约】它是"插进任何宿主都不会改变原有行为"的全部依据。
/// 一旦未录制时它也写输出，ARA 宿主上正常渲染的实例就会被静音或直通掉。
#[test]
fn an_unarmed_capture_path_leaves_the_snapshot_output_alone() {
    let model = hifishifter_plugin::ara::model::ModelHandle::new();
    let mut processor = Processor::create().unwrap();
    processor
        .extension_owner
        .bind_to_document(
            model.session(),
            ara2_bridge::core::ApiGeneration::V2Final,
            ara2_bridge::plugin::ExtensionRoles::all(),
            ara2_bridge::plugin::ExtensionRoles::PLAYBACK_RENDERER,
            None,
        )
        .unwrap();
    processor.extension_owner.snapshots[0]
        .publish(hifishifter_plugin::render::snapshot::PlaybackSnapshot {
            sample_rate: 44100,
            origin_sample: 0,
            left: vec![0.7; 4],
            right: vec![0.7; 4],
            covered: Vec::new(),
            _reservation: None,
        })
        .unwrap();
    let mut source = [0.1_f32; 4];
    let mut input_planes = [source.as_mut_ptr(), source.as_mut_ptr()];
    let mut input = AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: input_planes.as_mut_ptr(),
    };
    let mut left = [9.0_f32; 4];
    let mut right = [9.0_f32; 4];
    let mut output_planes = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut output = AudioBusBuffers {
        num_channels: 2,
        silence_flags: 3,
        channel_buffers: output_planes.as_mut_ptr(),
    };
    let mut context = hifishifter_plugin::audio_abi::ProcessContext {
        state: 1 << 1,
        sample_rate: 44100.0,
        project_time_samples: 0,
        ..Default::default()
    };
    let mut data = ProcessData {
        process_mode: 0,
        num_samples: 4,
        num_inputs: 1,
        num_outputs: 1,
        inputs: &raw mut input,
        outputs: &raw mut output,
        process_context: &raw mut context,
        ..Default::default()
    };
    let result =
        unsafe { (AUDIO_VTBL.process)(audio_ptr(&mut *processor), (&raw mut data).cast()) };
    assert_eq!(result, K_RESULT_OK);
    assert_eq!(
        left, [0.7_f32; 4],
        "未录制时必须输出快照，而不是直通宿主输入"
    );
    assert_eq!(right, [0.7_f32; 4]);
}

/// **渲染旁路**：录完之后插件必须发布自己的快照，而不是永远静音。
///
/// 【为什么这条是 Capture 的验收核心】捕获、投影、时间线都可以全绿，而插件**没有
/// 声音** —— 只要 `renders()` 没算上 Capture，或者 `prepare()` 因为没有 ARA 文档
/// 而静默早退。这条用例走完整条路：录 → 停 → `renders()` → 准备 → 读快照。
#[test]
fn a_recorded_take_is_rendered_and_published_through_the_snapshot_reader() {
    let mut processor = Processor::create().unwrap();
    let raw = (&mut *processor) as *mut Processor;
    // SAFETY: processor 在本次用例期间存活。
    let owner = unsafe { (*raw).extension_owner.clone() };
    owner.note_binding_window_closed_without_ara();
    owner.set_setup_sample_rate(48_000.0);
    assert!(!owner.renders(), "还没录，不该渲染（应保持静音）");

    owner.capture().start().expect("已声明 48 kHz");
    let frames = 64_usize;
    let source: &'static mut [f32] = Box::leak(vec![0.6_f32; frames].into_boxed_slice());
    for block in 0..8_i64 {
        let mut input_planes = [source.as_mut_ptr(), source.as_mut_ptr()];
        let mut input = AudioBusBuffers {
            num_channels: 2,
            silence_flags: 0,
            channel_buffers: input_planes.as_mut_ptr(),
        };
        let mut left = [0.0_f32; 64];
        let mut right = [0.0_f32; 64];
        let mut output_planes = [left.as_mut_ptr(), right.as_mut_ptr()];
        let mut output = AudioBusBuffers {
            num_channels: 2,
            silence_flags: 3,
            channel_buffers: output_planes.as_mut_ptr(),
        };
        let mut context = hifishifter_plugin::audio_abi::ProcessContext {
            state: 1 << 1,
            sample_rate: 48_000.0,
            project_time_samples: block * frames as i64,
            ..Default::default()
        };
        let mut data = ProcessData {
            process_mode: 0,
            num_samples: frames as i32,
            num_inputs: 1,
            num_outputs: 1,
            inputs: &raw mut input,
            outputs: &raw mut output,
            process_context: &raw mut context,
            ..Default::default()
        };
        let result = unsafe { (AUDIO_VTBL.process)(audio_ptr(raw), (&raw mut data).cast()) };
        assert_eq!(result, K_RESULT_OK);
    }
    owner.capture().stop().expect("应当产生一个 take");
    assert!(owner.renders(), "有素材之后必须接管渲染");

    owner.arm_capture_rendering();
    // 同步准备一次（生产路径由 UI 定时器排队驱动；这里直接调以免依赖线程调度）。
    //
    // 【为什么这里不要求会话已加载】实时通路的准备**不等待**会话加载：会话没加载完
    // 时它照常发布一份"没有用户曲线"的结果（否则播放永远是直通），版本号里的
    // `with_curves` 位保证会话一加载就会重算一次。只有离线准备才等
    // （见 `capture_prepare_job_offline`）。
    owner
        .capture_prepare_job(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
            false,
        )))
        .expect("准备必须成功");

    // 按**真实读者路径**取音：48 kHz 工程落在 48k 快照上。
    let mut left = vec![0.0_f32; 64];
    let mut right = vec![0.0_f32; 64];
    let mut planes = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut bus = AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: planes.as_mut_ptr(),
    };
    // SAFETY: bus 的形状与长度由本用例保证；publisher 由 owner 保留。
    let ready = unsafe {
        owner.snapshots[1].copy_block(
            0,
            48_000,
            &mut hifishifter_plugin::audio_abi::output_bus(&mut bus),
            64,
        )
    };
    assert!(ready, "录制之后必须有一份可读的快照");
    // 【为什么不比对具体样本值】这条通路下游是内核的合成（可能含神经网络声码器），
    // 具体波形不是本用例的契约。契约是"有内容、且不是全零静音"。
    let energy: f32 = left.iter().chain(right.iter()).map(|s| s.abs()).sum();
    assert!(energy > 0.0, "发布出来的快照不能是全零（那就是没出音）");
}

/// **负的 pre-roll 通过真实 process 入口也会被夹到工程 0。**
///
/// 【为什么在 ABI 边界再测一次】Capture 的单元测试只证明状态机；这里证明
/// `audio_process_inner` → `capture_observe` → `on_block_with_flow` 这条真实链路
/// 也把负位置夹掉，从而不会再生成负起点 clip。
#[test]
fn a_negative_preroll_block_is_recorded_from_project_zero() {
    let mut processor = Processor::create().unwrap();
    let raw = (&mut *processor) as *mut Processor;
    // SAFETY: processor 在本次用例期间存活；extension_owner 是它的字段。
    let owner = unsafe { &(*raw).extension_owner };
    owner.note_binding_window_closed_without_ara();
    owner.set_setup_sample_rate(48_000.0);
    owner.capture().start().unwrap();

    let block_frames = 8_usize;
    let source: &'static mut [f32] = Box::leak(vec![0.5_f32; block_frames].into_boxed_slice());
    let mut input_planes = [source.as_mut_ptr(), source.as_mut_ptr()];
    let mut input = AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: input_planes.as_mut_ptr(),
    };
    let mut left = [0.0_f32; 8];
    let mut right = [0.0_f32; 8];
    let mut output_planes = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut output = AudioBusBuffers {
        num_channels: 2,
        silence_flags: 3,
        channel_buffers: output_planes.as_mut_ptr(),
    };
    let mut context = hifishifter_plugin::audio_abi::ProcessContext {
        state: 1 << 1,
        sample_rate: 48_000.0,
        // 4 帧 pre-roll + 4 帧工程内容。
        project_time_samples: -4,
        ..Default::default()
    };
    let mut data = ProcessData {
        process_mode: 0,
        num_samples: block_frames as i32,
        num_inputs: 1,
        num_outputs: 1,
        inputs: &raw mut input,
        outputs: &raw mut output,
        process_context: &raw mut context,
        ..Default::default()
    };
    let result = unsafe { (AUDIO_VTBL.process)(audio_ptr(raw), (&raw mut data).cast()) };
    assert_eq!(result, K_RESULT_OK);
    let take = owner.capture().stop().unwrap();
    assert_eq!(take, 1);
    let (timeline, _, _) = owner.capture().render_input().expect("有素材");
    let clip = &timeline.clips[0];
    assert_eq!(clip.start_sec, 0.0, "负 pre-roll 不得进入 clip");
    assert!((clip.length_sec - 4.0 / 48_000.0).abs() < 1e-12);
    assert_eq!(
        owner
            .capture()
            .capture_diagnostics()
            .unwrap()
            .preroll_frames_dropped,
        4
    );
}

/// **`kPlaying` 滞后一块：真实 process 入口用下一块的连续性把开头补回来。**
#[test]
fn a_lagging_playing_bit_still_captures_the_first_process_block() {
    let mut processor = Processor::create().unwrap();
    let raw = (&mut *processor) as *mut Processor;
    // SAFETY: processor 在本次用例期间存活；extension_owner 是它的字段。
    let owner = unsafe { &(*raw).extension_owner };
    owner.note_binding_window_closed_without_ara();
    owner.set_setup_sample_rate(48_000.0);
    owner.capture().start().unwrap();

    let block_frames = 8_usize;
    let source: &'static mut [f32] = Box::leak(vec![0.5_f32; block_frames].into_boxed_slice());
    for block in 0..2_i64 {
        let mut input_planes = [source.as_mut_ptr(), source.as_mut_ptr()];
        let mut input = AudioBusBuffers {
            num_channels: 2,
            silence_flags: 0,
            channel_buffers: input_planes.as_mut_ptr(),
        };
        let mut left = [0.0_f32; 8];
        let mut right = [0.0_f32; 8];
        let mut output_planes = [left.as_mut_ptr(), right.as_mut_ptr()];
        let mut output = AudioBusBuffers {
            num_channels: 2,
            silence_flags: 3,
            channel_buffers: output_planes.as_mut_ptr(),
        };
        let mut context = hifishifter_plugin::audio_abi::ProcessContext {
            // 起播窗口：宿主还没有置 kPlaying。
            state: 0,
            sample_rate: 48_000.0,
            project_time_samples: block * block_frames as i64,
            ..Default::default()
        };
        let mut data = ProcessData {
            process_mode: 0,
            num_samples: block_frames as i32,
            num_inputs: 1,
            num_outputs: 1,
            inputs: &raw mut input,
            outputs: &raw mut output,
            process_context: &raw mut context,
            ..Default::default()
        };
        let result = unsafe { (AUDIO_VTBL.process)(audio_ptr(raw), (&raw mut data).cast()) };
        assert_eq!(result, K_RESULT_OK);
    }

    let take = owner.capture().stop().unwrap();
    assert_eq!(take, 1);
    let (timeline, _, _) = owner.capture().render_input().expect("有素材");
    let clip = &timeline.clips[0];
    assert_eq!(clip.start_sec, 0.0);
    assert!(
        (clip.length_sec - 16.0 / 48_000.0).abs() < 1e-12,
        "两块都要在 take 里（第一块由 lookbehind 补回）"
    );
    assert_eq!(
        owner
            .capture()
            .capture_diagnostics()
            .unwrap()
            .pending_committed,
        1
    );
}

/// **停播/预渲染留下的远位置不能把起播块清成静音。**
///
/// 【为什么在 ABI 边界测】`note_block_position` 的单元测试只证明判据；这里证明
/// `audio_process_inner` 的门控真的按新判据放行，且输出仍是宿主原声（没有素材时）。
#[test]
fn a_stale_prefetch_block_does_not_silence_the_playback_start() {
    let mut processor = Processor::create().unwrap();
    let raw = (&mut *processor) as *mut Processor;
    // SAFETY: processor 在本次用例期间存活；extension_owner 是它的字段。
    let owner = unsafe { &(*raw).extension_owner };
    owner.note_binding_window_closed_without_ara();

    let block_frames = 8_usize;
    let source: &'static mut [f32] = Box::leak(vec![0.5_f32; block_frames].into_boxed_slice());
    let mut observed = Vec::new();
    for (index, start) in [480_000_i64, 48_000].into_iter().enumerate() {
        let mut input_planes = [source.as_mut_ptr(), source.as_mut_ptr()];
        let mut input = AudioBusBuffers {
            num_channels: 2,
            silence_flags: 0,
            channel_buffers: input_planes.as_mut_ptr(),
        };
        let mut left = [0.0_f32; 8];
        let mut right = [0.0_f32; 8];
        let mut output_planes = [left.as_mut_ptr(), right.as_mut_ptr()];
        let mut output = AudioBusBuffers {
            num_channels: 2,
            silence_flags: 3,
            channel_buffers: output_planes.as_mut_ptr(),
        };
        let mut context = hifishifter_plugin::audio_abi::ProcessContext {
            state: 0,
            sample_rate: 48_000.0,
            project_time_samples: start,
            ..Default::default()
        };
        let mut data = ProcessData {
            process_mode: 0,
            num_samples: block_frames as i32,
            num_inputs: 1,
            num_outputs: 1,
            inputs: &raw mut input,
            outputs: &raw mut output,
            process_context: &raw mut context,
            ..Default::default()
        };
        let result = unsafe { (AUDIO_VTBL.process)(audio_ptr(raw), (&raw mut data).cast()) };
        assert_eq!(result, K_RESULT_OK);
        observed.push((index, left, right));
    }
    assert_eq!(
        observed[0].1, [0.5; 8],
        "本流第一次出现 ⇒ 允许出音一次（重复由区间去重抑制）"
    );
    assert_eq!(
        observed[1].1, [0.5; 8],
        "块首从旧位置回到播放头 ⇒ 不得被旧高水位清掉"
    );
    assert_eq!(observed[1].2, [0.5; 8]);
}
