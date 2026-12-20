use super::*;

/// 按音频线程的真实顺序喂两个块位置，回答"守卫认为宿主在不在推进位置"。
///
/// 【为什么走生产代码而不是自己算】判据长在 `note_block_position` 里；测试自己再算
/// 一遍就只是测了自己。
fn transport_running_after(
    owner: &Arc<ExtensionOwner>,
    previous: (i64, usize),
    current: (i64, usize),
) -> bool {
    owner.note_block_position(previous.0, previous.1);
    owner.note_block_position(current.0, current.1);
    owner.capture_transport_running()
}

/// **起播的第一个块不能被吞掉。**
///
/// 【为什么这是"播放后约 1 秒没声音"的回归测试】停播清输出是对的，但判据此前是
/// "连着两步向前"。它隐含要求宿主把一次起播切成至少两个块 —— 宿主没有这个义务：
/// 块长由宿主决定（实测上限 6 秒）。于是一个 1 秒的起播块只算"一步"，**整块 1 秒
/// 被清成静音**。判据改成"块尾是否越过上一块的块尾"之后，一个块就足以证明时间轴在走。
#[test]
fn the_first_blocks_of_playback_are_not_swallowed() {
    let owner = insert_owner();
    // 第一个块：本流的首次出现 ⇒ 允许出音一次（重复由 last_emitted 抑制）。
    owner.note_block_position(0, 480);
    assert!(
        owner.capture_transport_running(),
        "本流第一块必须能出音一次，而不是保守清空"
    );
    // 停播：同一个块被反复 process ⇒ 块尾不动 ⇒ 不前进 ⇒ 清输出是对的。
    assert!(
        !transport_running_after(&owner, (0, 480), (0, 480)),
        "位置钉住不动就是在停"
    );
    // 起播：块尾前进 ⇒ 立刻出声，不再需要第二个块确认。
    assert!(
        transport_running_after(&owner, (0, 480), (480, 480)),
        "块尾前进就是证据，不得多等一块"
    );
}

/// **一个长块也必须算前进。**
///
/// 【为什么单独钉住】这正是用户报障的现场：宿主把起播压成一个约 1 秒的块。
/// 只看块头时它只算"一步"；块尾把整块的长度算进来，于是立刻成立。
#[test]
fn a_single_long_block_at_playback_start_is_not_swallowed() {
    let owner = insert_owner();
    owner.note_block_position(0, 512); // 停播时的光标块
    owner.note_block_position(0, 48_000); // 起播：宿主一次给 1 秒
    assert!(
        owner.capture_transport_running(),
        "一个长块也必须算前进，否则整秒会被清空"
    );
}

/// **停播时向后 seek，代价至多一块音频**。
///
/// 【为什么不再要求"完全不放声"】预渲染/ASIO Guard 的块在门控看来就是"位置向后
/// 跳"；如果向后一律判停，起播窗口会在"清/不清"之间反复切（用户听到的正是开头
/// 卡顿）。一次 seek 的一声是 DAW 里预期内的瞬态，与第七轮已经接受的向前 seek
/// 代价对称。
#[test]
fn a_backward_seek_costs_at_most_one_block() {
    let owner = insert_owner();
    owner.note_block_position(96_000, 480);
    assert!(
        owner.note_block_position(48_000, 480),
        "块首移动就是推进证据；不能因为方向向后就清掉起播/预渲染块"
    );
    // 之后的连续前进仍然能正常识别。
    assert!(owner.note_block_position(48_480, 480));
}

/// **停播时向前拖一次播放头，代价是至多一块音频。**
///
/// 【为什么接受这个代价】另一个方向的错法是把**整块**（可达数秒）静音。一次 seek
/// 出一声是 DAW 里预期内的行为，而整秒无声不是。判据一旦能分辨"钉住"与"前进"，
/// 就不该再为单次跳变牺牲一个块。
#[test]
fn a_forward_jump_while_stopped_costs_at_most_one_block() {
    let owner = insert_owner();
    // 位置钉在 0 很久（停播），然后用户把光标拖到 10 秒处：块尾前进一次。
    owner.note_block_position(0, 480);
    owner.note_block_position(0, 480);
    owner.note_block_position(480_000, 480);
    assert!(owner.capture_transport_running(), "前进一次即算在走");
    // 下一块钉在新位置 ⇒ 立刻回到静音，不会持续出声。
    assert!(
        !transport_running_after(&owner, (480_000, 480), (480_000, 480)),
        "钉住不动 = 停播"
    );
}

/// 真的停播时**仍然**清输出：位置钉住不动。
///
/// 【为什么这条必须与上一条同时钉住】只放宽不放守会让 REAPER 停播时把同一小段音频
/// 反复送出去 —— 听起来是一个嗡嗡声，比静音更糟。
#[test]
fn a_really_stopped_host_is_not_treated_as_running() {
    let owner = insert_owner();
    assert!(
        !transport_running_after(&owner, (96_000, 480), (96_000, 480)),
        "钉住不动 = 停播"
    );
}

/// **ARA 实例的守卫恒为假**：它的输出语义由 ARA 通路决定。
///
/// 【为什么必须钉住】这个守卫写在 `process` 里所有实例都会经过的地方。若它对绑定实例
/// 返回真，"停播即静音"这条既有契约就在 ARA 宿主里静默失效 —— 那是整条 ARA 通路的
/// 输出行为变化，而不是一次修 bug。
#[test]
fn a_bound_ara_instance_keeps_its_output() {
    let (model, owner, _identity) = crate::test_support::fixture();
    assert!(owner.is_bound());
    assert!(
        !transport_running_after(&owner, (0, 48_000), (48_000, 48_000)),
        "绑定的实例必须保持『停播即静音』的既有行为"
    );
    model.session().close();
}

/// **停播/预渲染留下的旧高水位不能压住起播块。**
///
/// 【为什么这条是用户报障的回归】旧实现比较“本块块尾是否越过上一块块尾”。
/// 宿主预渲染的块可以落在播放头**之后**；起播后播放头还没追上它时，每一块都被
/// 判成“没前进”，于是开头约 0.7 秒被清成静音/卡顿。新判据只看当前块与上一块：
/// 块首从旧位置移到播放头 ⇒ 立刻是推进。
#[test]
fn a_stale_prefetch_position_does_not_suppress_the_start() {
    let owner = insert_owner();
    owner.note_block_position(480_000, 512); // 预渲染/停播留下的远位置
    assert!(
        owner.note_block_position(48_000, 512),
        "块首回到播放头就是推进；不能等播放头越过旧高水位"
    );
}

/// **乱序/重复块不再让门控在“清/不清”之间抖动。**
#[test]
fn out_of_order_blocks_do_not_toggle_the_gate() {
    let owner = insert_owner();
    owner.note_block_position(48_000, 512);
    for (start, frames) in [(48_512, 512), (48_000, 512), (48_512, 512)] {
        assert!(
            owner.note_block_position(start, frames),
            "块首变化就是推进证据；乱序不能把整块清掉"
        );
    }
}

/// **停播时 `kPlaying == 0` 且块首钉住：仍然判停。**
#[test]
fn a_pinned_block_with_the_same_geometry_is_still_stopped() {
    let owner = insert_owner();
    owner.note_block_position(48_000, 512);
    assert!(
        !owner.note_block_position(48_000, 512),
        "同头同长 = 停播证据（唯一的例外是起播第一块，捕获侧用 lookbehind 补）"
    );
}

/// **武装 + `kPlaying` 滞后的起播：输出立刻按“录制中”直通，而不是旧处理结果。**
#[test]
fn an_armed_lagging_start_does_not_play_the_previous_result() {
    let owner = insert_owner();
    record(&owner, 256);
    owner.sync_raw_tape();
    owner.snapshots[0].publish(processed_snapshot()).unwrap();
    owner.snapshots[1].publish(processed_snapshot()).unwrap();
    owner
        .capture_ready_revision
        .store(owner.capture.revision(), Ordering::Release);
    owner.capture().start().unwrap();
    // 起播：位置前进，但宿主还没置 kPlaying。
    owner.note_block_position(0, 512);
    owner.note_block_position(512, 512);
    owner
        .capture()
        .observe(&hifishifter_capture::recorder::InputBlock {
            start: 512,
            frames: 512,
            sample_rate: 48_000.0,
            planes: [None, None],
            playing: false,
        });
    assert_eq!(
        owner.capture_output(),
        CaptureOutput::Recording,
        "位置流在推进 ⇒ 不能再把上一版处理结果盖在新演奏上"
    );
    owner.capture().cancel();
}

/// **新捕获世代的第一块必须监听输入，不能读上一张 take。**
///
/// 【问题 3 的直接回归】停止 -> 再播的第一块没有 kPlaying 上升沿、位置也可能与
/// 停止前相同；旧实现据此回到 Processed，而那份快照属于上一张 take。
#[test]
fn a_new_capture_epoch_start_block_is_recording_not_the_previous_result() {
    let owner = insert_owner();
    record(&owner, 256);
    owner.sync_raw_tape();
    owner.snapshots[0].publish(processed_snapshot()).unwrap();
    owner.snapshots[1].publish(processed_snapshot()).unwrap();
    owner
        .capture_ready_revision
        .store(owner.capture.revision(), Ordering::Release);
    owner.capture().start().unwrap();
    let evidence = BlockEvidence {
        stream: ProcessStream::Realtime,
        position: 0,
        frames: 512,
        playing: true,
        recording: false,
        playing_rising: false,
        recording_rising: false,
        phase: TransportPhase::Start,
        had_previous: true,
        allow_output: true,
        start_window: false,
        transport_active: true,
        transport_paused: false,
        repeated_nonzero: false,
        cycle_wrap: false,
        rebase_frames: 0,
        split: BlockSplit::whole(0, 512),
        capture_epoch: owner.capture().capture_epoch(),
        processing: 0,
        ..Default::default()
    };
    assert_eq!(
        owner.capture_output_with(Some(evidence)),
        CaptureOutput::Recording,
        "新世代的第一块必须监听输入，不能读上一张 take 的 processed 快照"
    );
    owner.capture().cancel();
}

/// **武装待命只监听输入，不读上一张 take。**
///
/// 【契约变更（第二轮）】armed 路径不再有“读旧 take”的分支：同一次 capture 会话里
/// 停止再播时 capture epoch 不变，旧实现据此合法地返回上一张 take 的 processed 快照，
/// 新一遍的前 250 ms 于是永远在放上一轮缓存。试听旧 take 只属于**未武装**的待命。
#[test]
fn armed_standby_monitors_the_input() {
    let owner = insert_owner();
    record(&owner, 256);
    owner.sync_raw_tape();
    owner.snapshots[0].publish(processed_snapshot()).unwrap();
    owner.snapshots[1].publish(processed_snapshot()).unwrap();
    owner
        .capture_ready_revision
        .store(owner.capture.revision(), Ordering::Release);
    owner.capture().start().unwrap();
    owner.note_block_position(0, 512);
    assert!(!owner.note_block_position(0, 512), "钉住 = 停播");
    owner
        .capture()
        .observe(&hifishifter_capture::recorder::InputBlock {
            start: 0,
            frames: 512,
            sample_rate: 48_000.0,
            planes: [None, None],
            playing: false,
        });
    assert_eq!(
        owner.capture_output(),
        CaptureOutput::Recording,
        "武装待命必须监听输入；上一张 take 只在未武装时试听"
    );
    owner.capture().cancel();
}

/// **未武装的待命仍能试听上一张 take 的处理结果。**
#[test]
fn unarmed_standby_auditions_the_previous_result() {
    let owner = insert_owner();
    record(&owner, 256);
    owner.sync_raw_tape();
    owner.snapshots[0].publish(processed_snapshot()).unwrap();
    owner.snapshots[1].publish(processed_snapshot()).unwrap();
    owner
        .capture_ready_revision
        .store(owner.capture.revision(), Ordering::Release);
    assert!(!owner.capture.is_armed());
    assert_eq!(owner.capture_output(), CaptureOutput::Processed);
}

/// **块级 trace 能区分“kPlaying 滞后但位置在推进”的起播窗口。**
#[test]
fn the_block_trace_records_a_lagging_start() {
    let owner = insert_owner();
    owner.init_block_trace();
    owner.capture().note_project_rate(48_000.0);
    owner.capture().start().unwrap();
    for start in [0_i64, 512] {
        owner.note_block_trace(
            0,
            0,
            ProcessStream::Realtime,
            start,
            start,
            512,
            false,
            TransportPhase::Rolling,
            false,
            false,
            1,
            true,
            true,
            hifishifter_capture::store::CaptureBlockOutcome::NotPlaying.code(),
            false,
            super::StreamTime::default(),
            48_000.0,
            false,
        );
    }
    let diagnostics = owner.block_diagnostics_json(8);
    assert_eq!(diagnostics["blocks_seen"], 2);
    assert_eq!(diagnostics["blocks_flow_without_playing"], 2);
    let trace = diagnostics["trace"].as_array().expect("trace array");
    assert_eq!(trace.len(), 2);
    assert_eq!(trace[0]["start"], 0);
    assert_eq!(trace[0]["playing"], false);
    assert_eq!(trace[0]["flow"], true);
    assert_eq!(trace[1]["start"], 512);
    assert!(owner.take_trace_wanted(), "可疑窗口必须请求一次落盘");
    assert!(!owner.take_trace_wanted(), "同一次窗口不得重复请求");
    owner.capture().cancel();
}

/// **prefetch 的移动不能替实时流的重复块作“在前进”的证。**
///
/// 【为什么这是“开头小段反复播放”的最小回归】两条流共用 `last_block_start` 时，
/// prefetch 每移动一次，实时流就会被判一次“前进”，门控随即放行同一小段。
#[test]
fn prefetch_movement_does_not_unlock_a_repeated_realtime_block() {
    let owner = insert_owner();
    assert!(
        owner
            .note_stream_position(ProcessStream::Realtime, 48_000, 512)
            .0
    );
    assert!(
        owner
            .note_stream_position(ProcessStream::Prefetch, 480_000, 32_768)
            .0
    );
    let (flow, had) = owner.note_stream_position(ProcessStream::Realtime, 48_000, 512);
    assert!(had);
    assert!(
        !flow,
        "同一个实时块在 prefetch 移动之后仍然是“重复”，不得被解锁"
    );
    assert!(!owner.capture_transport_running());
}

/// **起播窗口内的静音不能被门控清掉。**
///
/// 【为什么这是问题一的输出侧回归】窗口内的前段可能是静音；按
/// `allow_output == false` 清掉它，内容出现时就是一次零→内容的阶跃。
/// `repeated_nonzero` 仍然必须阻止 FL 停播继续出声。
#[test]
fn the_start_window_keeps_the_output_open_across_pinned_silence() {
    let owner = insert_owner();
    let evidence = BlockEvidence {
        stream: ProcessStream::Realtime,
        position: 0,
        frames: 512,
        playing: false,
        recording: false,
        playing_rising: false,
        recording_rising: false,
        phase: TransportPhase::Resting,
        had_previous: true,
        allow_output: false,
        start_window: true,
        repeated_nonzero: false,
        cycle_wrap: false,
        rebase_frames: 0,
        split: BlockSplit::whole(0, 512),
        capture_epoch: 1,
        processing: 0,
        transport_active: true,
        transport_paused: false,
        ..Default::default()
    };
    assert!(
        owner.capture_should_emit(Some(evidence), false),
        "窗口内静音必须放行，否则内容出现时是零→内容的阶跃"
    );
    let repeated = BlockEvidence {
        repeated_nonzero: true,
        ..evidence
    };
    assert!(
        !owner.capture_should_emit(Some(repeated), false),
        "FL 停播的重复非零内容仍然必须被门控"
    );
}

/// **门控清零后的第一块必须淡入，而不是原样输出。**
#[test]
fn a_gate_clear_arms_a_fade_in_on_resume() {
    let owner = insert_owner();
    let frames = 64_usize;
    let mut first = vec![0.5_f32; frames];
    let mut second = vec![0.5_f32; frames];
    let mut planes = [first.as_mut_ptr(), second.as_mut_ptr()];
    let mut bus = crate::audio_abi::AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: planes.as_mut_ptr(),
    };
    // 先建立"上一块输出的尾巴"。
    unsafe {
        owner.apply_output_declick(
            ProcessStream::Realtime,
            &mut crate::audio_abi::output_bus(&mut bus),
            frames,
        )
    };
    // 门控清零：写尾巴→0，并武装下一次淡入。
    unsafe {
        owner.apply_gate_fade_out(
            ProcessStream::Realtime,
            &mut crate::audio_abi::output_bus(&mut bus),
            frames,
        )
    };
    assert_eq!(first[frames - 1], 0.0);
    // 恢复：整块内容为 0.5，前 64 帧必须从 0 单调升到 0.5。
    for sample in first.iter_mut().chain(second.iter_mut()) {
        *sample = 0.5;
    }
    unsafe {
        owner.apply_output_declick(
            ProcessStream::Realtime,
            &mut crate::audio_abi::output_bus(&mut bus),
            frames,
        )
    };
    assert!(
        first.windows(2).all(|pair| pair[0] <= pair[1]),
        "恢复后的前 64 帧必须单调淡入"
    );
    assert!(
        first[0] < 0.1 && (first[frames - 1] - 0.5).abs() < 1e-6,
        "第一帧接近 0、最后一帧到完整幅度（实测 {:?}）",
        (first[0], first[frames - 1])
    );
}

/// **prefetch/offline 的输出永远不被传输状态门控。**
#[test]
fn prefetch_and_offline_never_look_stopped() {
    let owner = insert_owner();
    for stream in [ProcessStream::Prefetch, ProcessStream::Offline] {
        let evidence = BlockEvidence {
            stream,
            position: 0,
            frames: 512,
            playing: false,
            recording: false,
            playing_rising: false,
            recording_rising: false,
            phase: TransportPhase::Rolling,
            had_previous: true,
            allow_output: false,
            start_window: false,
            repeated_nonzero: false,
            cycle_wrap: false,
            rebase_frames: 0,
            split: BlockSplit::whole(0, 512),
            capture_epoch: 1,
            processing: 0,
            transport_active: true,
            transport_paused: false,
            ..Default::default()
        };
        assert!(
            owner.capture_should_emit(Some(evidence), false),
            "{stream:?} 的输出稍后才被播放，不能因为此刻 kPlaying=0 被清空"
        );
    }
    let realtime = BlockEvidence {
        stream: ProcessStream::Realtime,
        position: 0,
        frames: 512,
        playing: false,
        recording: false,
        playing_rising: false,
        recording_rising: false,
        phase: TransportPhase::Rolling,
        had_previous: true,
        allow_output: false,
        start_window: false,
        repeated_nonzero: false,
        cycle_wrap: false,
        rebase_frames: 0,
        split: BlockSplit::whole(0, 512),
        capture_epoch: 1,
        processing: 0,
        transport_active: true,
        transport_paused: false,
        ..Default::default()
    };
    assert!(!owner.capture_should_emit(Some(realtime), false));
    assert!(owner.capture_should_emit(
        Some(BlockEvidence {
            allow_output: true,
            ..realtime
        }),
        false
    ));
}

/// **面板读数按流取 OR：prefetch 的 0 不能清掉实时流的 1。**
#[test]
fn prefetch_playing_zero_does_not_clear_realtime_playing() {
    let owner = insert_owner();
    let samples: &'static [f32] = Box::leak(vec![0.25_f32; 8].into_boxed_slice());
    let realtime = InputBlock {
        start: 0,
        frames: 8,
        sample_rate: 48_000.0,
        planes: [Some(samples), Some(samples)],
        playing: true,
    };
    owner
        .capture()
        .observe_with_stream(&realtime, ProcessStream::Realtime);
    let prefetch = InputBlock {
        playing: false,
        ..realtime
    };
    owner
        .capture()
        .observe_with_stream(&prefetch, ProcessStream::Prefetch);
    assert!(
        owner.capture().host_playing(),
        "prefetch 的 kPlaying=0 不得覆盖实时流的 kPlaying=1"
    );
    assert!(!owner.capture().capture_stream_playing(), "尚未选举捕获流");
}

/// **位置钉住：第一块之后进入 Resting，块长抖动不能把它重新判成前进。**
#[test]
fn a_pinned_stream_enters_resting_after_the_first_block() {
    let owner = insert_owner();
    assert!(
        owner
            .note_stream_position(ProcessStream::Realtime, 0, 512)
            .0,
        "首块允许一次"
    );
    assert!(
        !owner
            .note_stream_position(ProcessStream::Realtime, 0, 512)
            .0,
        "同一块首的第二次出现是 Resting"
    );
    assert!(
        !owner
            .note_stream_position(ProcessStream::Realtime, 0, 480)
            .0,
        "停播时块长抖动不是位置推进"
    );
}

/// **停播块之后出现一个显著更大的块：只允许一次扩展，然后回到 Resting。**
#[test]
fn a_pinned_start_that_grows_once_is_allowed_then_rests() {
    let owner = insert_owner();
    owner.note_stream_position(ProcessStream::Realtime, 0, 512);
    assert!(
        !owner
            .note_stream_position(ProcessStream::Realtime, 0, 512)
            .0
    );
    assert!(
        owner
            .note_stream_position(ProcessStream::Realtime, 0, 32_768)
            .0,
        "显著更大的块是起播候选，允许一次"
    );
    assert!(
        !owner
            .note_stream_position(ProcessStream::Realtime, 0, 32_768)
            .0,
        "扩展只允许一次，重复块必须 Resting"
    );
}

/// **真正播放：每个块首都在前进，永远不进入 Resting。**
#[test]
fn a_real_playback_never_rests() {
    let owner = insert_owner();
    for index in 0..8_i64 {
        assert!(
            owner
                .note_stream_position(ProcessStream::Realtime, index * 512, 512)
                .0,
            "连续前进的第 {index} 块不能 Resting"
        );
    }
}
