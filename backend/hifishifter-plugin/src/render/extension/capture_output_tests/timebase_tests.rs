use super::*;

/// **工程位置钉住、continuous 前进：有效位置按增量跟随。**
#[test]
fn a_pinned_project_position_follows_continuous_time() {
    use crate::audio_abi::ProcessContext;
    let owner = insert_owner();
    let mut context = ProcessContext {
        state: crate::audio_abi::PROCESS_CONTEXT_CONTINUOUS_VALID,
        sample_rate: 48_000.0,
        project_time_samples: 0,
        continuous_time_samples: 0,
        ..Default::default()
    };
    let first = owner.note_stream_block(ProcessStream::Realtime, &context, 512, false, false);
    assert_eq!(first.position, 0);
    context.continuous_time_samples = 512;
    let second = owner.note_stream_block(ProcessStream::Realtime, &context, 512, false, false);
    assert_eq!(second.position, 512);
    assert_eq!(
        PositionSource::from_code(
            owner.streams[ProcessStream::Realtime.index()]
                .last_source
                .load(Ordering::Acquire)
        ),
        Some(PositionSource::Continuous)
    );
    context.continuous_time_samples = 1_024;
    let third = owner.note_stream_block(ProcessStream::Realtime, &context, 512, false, false);
    assert_eq!(third.position, 1_024);
    assert_eq!(third.phase, TransportPhase::Rolling);
}

/// **宿主报出新位置时，计数器立刻让位（R3）。**
///
/// 【为什么这条取代了"偏移锁存"那条】旧实现把"宿主报的位置比累积时钟落后"锁存成一个
/// 偏移，之后每一块都用它重建位置。锁存一生效就再也不清，于是**整场会话**都走"我们
/// 自己的位置"；而用户回到起点再播 0.7 s 时，那个差恰好落在 1.5 s 容差之内 ⇒ 位置被
/// 强制成"上一遍末尾 + 块长"，整遍内容偏移一个循环长度。
///
/// 现在没有偏移：宿主每报一次位置，锚点就搬到那里（R3），计数器归零。差值只记进
/// `jumps`，交给捕获侧做记账纠正。
#[test]
fn a_host_position_report_re_anchors_the_counter() {
    use crate::audio_abi::ProcessContext;
    let owner = insert_owner();
    let geometry = &owner.streams[ProcessStream::Realtime.index()];
    let mut context = ProcessContext {
        state: crate::audio_abi::PROCESS_CONTEXT_PLAYING,
        sample_rate: 48_000.0,
        project_time_samples: 0,
        ..Default::default()
    };
    // 起播窗口：位置钉住，我们按块长接着数。
    // 【为什么必须喂内容指纹】生产路径对每个非零帧块都会调 `note_activity`；
    // 计数器"凭什么前进"的判据就是它（`flowing()`）。测试不喂就等于告诉插件
    // "内容逐块相同"—— 那正是停播重复投递的形状，计数器理应不动。
    owner.streams[ProcessStream::Realtime.index()].note_activity(0xA001);
    let first = owner.note_stream_block(ProcessStream::Realtime, &context, 512, true, false);
    assert_eq!(first.position, 0);
    owner.streams[ProcessStream::Realtime.index()].note_activity(0xA002);
    let second = owner.note_stream_block(ProcessStream::Realtime, &context, 512, false, false);
    assert_eq!(second.position, 512, "钉住期间按块长前进");
    owner.streams[ProcessStream::Realtime.index()].note_activity(0xA003);
    let third = owner.note_stream_block(ProcessStream::Realtime, &context, 512, false, false);
    assert_eq!(third.position, 1_024);
    // 宿主恢复报告：它说真实位置是 1 500，而我们数到了 1 024。
    context.project_time_samples = 1_500;
    let fourth = owner.note_stream_block(ProcessStream::Realtime, &context, 512, false, false);
    assert_eq!(
        fourth.position, 1_500,
        "宿主报的位置永远赢 —— 不做任何'纠正'"
    );
    assert_eq!(
        geometry.jumps.load(Ordering::Acquire),
        1,
        "差值必须被记成一次 jump（交给捕获侧纠正）"
    );
    assert_eq!(
        geometry.last_jump.load(Ordering::Acquire),
        1_500 - 1_536,
        "jump 是带符号的：正 = 计数器落后于宿主（计数器已经数到 1 536）"
    );
    assert!(
        fourth.resync,
        "宿主纠正了我们数出来的位置 ⇒ 交给捕获侧桥接/裁剪"
    );
    // 之后继续按块长前进：锚点已经是宿主的读数，计数器从它起算。
    // 内容在变化 ⇒ 计数器有权推进（第一块的指纹只建立基线，第二次才有"变化"）。
    owner.streams[ProcessStream::Realtime.index()].note_activity(0xB001);
    owner.streams[ProcessStream::Realtime.index()].note_activity(0xB002);
    let fifth = owner.note_stream_block(ProcessStream::Realtime, &context, 512, false, false);
    assert_eq!(fifth.position, 2_012, "新锚点 + 一块长");
}

/// **用户回到起点再播（0.7 s 循环）必须是新 pass，不是"读数滞后"。**
///
/// 【为什么这是本轮最重要的一条回归】这是用户报障的原话：「反复播放 0.7 s 左右的长度，
/// 播放的内容完全与它应该输出的内容对不上」。0.7 s 小于旧实现的 1.5 s 容差，于是回退
/// 被当成"宿主读数滞后"吞掉，位置被强制成"上一遍末尾 + 块长" —— 整遍偏移一个循环长度。
#[test]
fn a_short_rewind_is_a_new_pass_not_a_drift() {
    use crate::audio_abi::ProcessContext;
    let owner = insert_owner();
    let geometry = &owner.streams[ProcessStream::Realtime.index()];
    let context = |position: i64| ProcessContext {
        state: crate::audio_abi::PROCESS_CONTEXT_PLAYING,
        sample_rate: 48_000.0,
        project_time_samples: position,
        ..Default::default()
    };
    // 第一遍：从 10 000 起播，播 0.7 s（33 块 @ 1024），宿主**每块都报位置**。
    let mut last = 0;
    for index in 0..33_i64 {
        let block = owner.note_stream_block(
            ProcessStream::Realtime,
            &context(10_000 + index * 1_024),
            1_024,
            index == 0,
            false,
        );
        last = block.position;
    }
    assert_eq!(last, 10_000 + 32 * 1_024);
    assert_eq!(
        geometry.clock_rewinds.load(Ordering::Acquire),
        0,
        "第一遍全程前进：不得有任何回退"
    );
    // 用户回到起点，再播一遍：宿主报的位置**退回** 10 000。
    let replay = owner.note_stream_block(
        ProcessStream::Realtime,
        &context(10_000),
        1_024,
        false,
        false,
    );
    assert_eq!(
        replay.position, 10_000,
        "回退必须从宿主报的位置重新开始，不能被当成'宿主读数滞后'而接着上一遍的末尾"
    );
    assert!(replay.new_pass, "回退 = 新 pass");
    assert_eq!(
        geometry.jumps.load(Ordering::Acquire),
        0,
        "pass 边界不是 jump：它是用户动作，不需要记账纠正"
    );
    // 第三遍：再播一次，位置仍从 10 000 起算（不是从上一遍末尾）。
    let third = owner.note_stream_block(
        ProcessStream::Realtime,
        &context(10_000),
        1_024,
        false,
        false,
    );
    assert_eq!(third.position, 10_000, "同一位置重复起播仍然落在同一处");
}

/// **短循环：块首相同但 continuous 前进 ⇒ cycle_wrap，强制 Rolling。**
#[test]
fn a_short_cycle_wrap_is_not_resting() {
    use crate::audio_abi::ProcessContext;
    let owner = insert_owner();
    let mut context = ProcessContext {
        state: crate::audio_abi::PROCESS_CONTEXT_CYCLE_ACTIVE
            | crate::audio_abi::PROCESS_CONTEXT_CYCLE_VALID
            | crate::audio_abi::PROCESS_CONTEXT_PROJECT_TIME_MUSIC_VALID
            | crate::audio_abi::PROCESS_CONTEXT_TEMPO_VALID
            | crate::audio_abi::PROCESS_CONTEXT_CONTINUOUS_VALID,
        sample_rate: 1_000.0,
        project_time_samples: 0,
        continuous_time_samples: 0,
        project_time_music: 0.0,
        cycle_start_music: 0.0,
        cycle_end_music: 1.0,
        tempo: 60.0,
        ..Default::default()
    };
    let first = owner.note_stream_block(ProcessStream::Realtime, &context, 1_000, false, false);
    assert_eq!(first.phase, TransportPhase::Start);
    context.continuous_time_samples = 1_000;
    let second = owner.note_stream_block(ProcessStream::Realtime, &context, 1_000, false, false);
    assert!(second.cycle_wrap, "continuous 前进而块首相同就是回卷");
    assert_eq!(second.phase, TransportPhase::Rolling);
}

/// **循环区域在工程采样域中的 `[start, end)` 必须与音乐时间一致。**
///
/// 【为什么这是循环合成的根】投影按 `(loop_start, loop_end)` 分组；起点或终点
/// 算错一个块，同一圈就会被拆成两个 Clip，或者把相邻的另一圈并进来。
#[test]
fn cycle_region_returns_the_loop_region_in_project_samples() {
    let owner = insert_owner();
    let context = crate::block_context::BlockContext {
        sample_rate: 48_000.0,
        project_time_samples: 96_000,
        cycle_active: true,
        cycle_valid: true,
        tempo: Some(120.0),
        music: Some(4.0),
        cycle_start_music: 0.0,
        cycle_end_music: 8.0,
        ..Default::default()
    };
    // 120 BPM：4 拍 = 2 s = 96 000 帧；8 拍循环 = 4 s = 192 000 帧。
    assert_eq!(
        owner.cycle_region(context, 48_000.0, 96_000),
        Some((0, 192_000))
    );
}

/// **块跨越循环终点：切成两段，后半段回到 cycle start。**
#[test]
fn a_block_crossing_the_cycle_end_is_split() {
    use crate::audio_abi::ProcessContext;
    let owner = insert_owner();
    let context = ProcessContext {
        state: crate::audio_abi::PROCESS_CONTEXT_CYCLE_ACTIVE
            | crate::audio_abi::PROCESS_CONTEXT_CYCLE_VALID
            | crate::audio_abi::PROCESS_CONTEXT_PROJECT_TIME_MUSIC_VALID
            | crate::audio_abi::PROCESS_CONTEXT_TEMPO_VALID,
        sample_rate: 1_000.0,
        project_time_samples: 3_900,
        project_time_music: 3.9,
        cycle_start_music: 0.0,
        cycle_end_music: 4.0,
        tempo: 60.0,
        ..Default::default()
    };
    let split = owner.block_split(&context, 200, 1_000.0, 3_900);
    assert_eq!(split.count, 2);
    assert_eq!(split.parts[0].position, 3_900);
    assert_eq!(split.parts[0].frames, 100);
    assert_eq!(split.parts[1].position, 0);
    assert_eq!(split.parts[1].input_offset, 100);
    assert_eq!(split.parts[1].frames, 100);
}
