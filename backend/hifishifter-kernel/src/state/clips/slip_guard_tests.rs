use super::*;

/// **非有限的源窗口必须被忽略，而不是 panic**（I-09）。
///
/// 【为什么这条测试值得存在】Alt+Slip 的输入来自指针位移，合成事件 / 极端缩放
/// 都可能送进 NaN / Inf。内核里所有 clamp 的边界都是常量，NaN 不会被 clamp
/// 拦住 —— 只要有一条路径把它写进状态，之后每一帧的投影都会产出 NaN 坐标，
/// 表现为「整个时间轴消失」或直接崩溃。
#[test]
fn a_non_finite_source_window_is_ignored_not_panicked() {
    let mut state = TimelineState::default();
    let track = state.tracks[0].id.clone();
    let clip = state
        .create_midi_clip(Some(track), 0.0, 4.0, "slip".into(), None, None)
        .unwrap();
    let (before_start, before_end) = {
        let c = state.clips.iter().find(|c| c.id == clip).unwrap();
        (c.source_start_sec, c.source_end_sec)
    };
    state.set_clip_state(
        &clip,
        None,
        None,
        None,
        Some(f64::NAN),
        Some(f64::INFINITY),
        None,
        None,
        None,
        None,
    );
    let after = state.clips.iter().find(|c| c.id == clip).unwrap();
    assert_eq!(after.source_start_sec, before_start, "NaN 不得写进窗口");
    assert_eq!(after.source_end_sec, before_end, "Inf 不得写进窗口");
    assert!(after.source_start_sec.is_finite());
    assert!(after.source_end_sec.is_finite());

    // 合法的平移仍然生效（护栏不能把正常路径一起挡掉）。
    state.set_clip_state(
        &clip,
        None,
        None,
        None,
        Some(before_start + 0.5),
        Some(before_end + 0.5),
        None,
        None,
        None,
        None,
    );
    let moved = state.clips.iter().find(|c| c.id == clip).unwrap();
    assert!((moved.source_start_sec - (before_start + 0.5)).abs() < 1e-9);
}

/// **把源窗口推到 ±1e6 之后，MIDI 内容与来源规则必须原样保留**（G-1）。
///
/// 【为什么这条测试值得存在】报告 6 的崩溃修好之后，真正需要钉住的是**它没有
/// 顺手改坏别的东西**。Slip 只该平移源窗口；而 MIDI Take 与音高来源都是"内容
/// 上的可选字段"，一次越界的 clamp 若写错位置（例如写进了 take 重建路径），
/// 症状会是"拖一下，这条 take 的 MIDI 内容没了"——它不崩、不报错，只是内容
/// 消失，而用户的工程里已经存不回来了。
///
/// 因此判据是三条：take 还在、来源还开着、窗口本身仍然有限。
#[test]
fn slip_with_extreme_window_keeps_the_take_intact() {
    let mut state = TimelineState::default();
    let track = state.tracks[0].id.clone();
    let clip = state
        .create_midi_clip(
            Some(track),
            0.0,
            4.0,
            "slip-midi".into(),
            Some(crate::midi_take::PitchSourceOptions::default()),
            None,
        )
        .unwrap();

    {
        let before = state.clips.iter().find(|c| c.id == clip).unwrap();
        assert!(
            before.midi_take.is_some(),
            "前提：这条片段必须带着 MIDI Take"
        );
        assert!(before.has_pitch_source(), "前提：这条片段必须已是音高来源");
    }

    for (start, end) in [
        (1_000_000.0_f64, 1_000_004.0_f64),
        (-1_000_000.0, -999_996.0),
    ] {
        state.set_clip_state(
            &clip,
            None,
            None,
            None,
            Some(start),
            Some(end),
            None,
            None,
            None,
            None,
        );
        let after = state.clips.iter().find(|c| c.id == clip).unwrap();
        assert!(after.midi_take.is_some(), "Slip 不得顺带丢掉 MIDI Take");
        assert!(after.has_pitch_source(), "Slip 不得顺带关掉音高来源");
        assert!(after.source_start_sec.is_finite());
        assert!(after.source_end_sec.is_finite());
        assert!((after.source_start_sec - start.clamp(-1_000_000.0, 1_000_000.0)).abs() < 1e-9);
    }
}
