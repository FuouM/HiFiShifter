use super::*;

/// **输出源切换必须去咔：第一块原样，第二块不得阶跃。**
///
/// 【为什么这是问题一 1c 的回归】咔声位置不固定的三个来源之一是"上一轮播放收在
/// `Raw`、这一轮首块是 `Processed`"。那种场合 `primed` 逻辑会整段跳过去咔，
/// 用户听到一次硬切。这条钉住"种类变化就淡化"。
#[test]
fn a_source_kind_change_on_the_first_block_still_fades() {
    let owner = insert_owner();
    // 【为什么先录一段】首块淡入只作用于 **Capture 播放通路**（未绑定 + 有素材）：
    // 那才是"我们自己算出来的内容从任意相位开始"的形状。没有素材时本流是"未录制、
    // 不动输出"，不该被淡化。
    record(&owner, 256);
    owner.sync_raw_tape();
    let stream = ProcessStream::Realtime;
    // 【T-S1-4：块长必须覆盖整条淡化带】Raw → Processed 是**同一段素材的两种处理**，
    // 走 20 ms 等功率交叉。用 64 帧的块去验一条 960 帧的淡化，"最后一帧到达新值"
    // 这条断言必然不成立 —— 那不是回归，是断言写错了对象。这里用与淡化带同宽的块，
    // 让"从旧值走到新值"在一屏之内可见。
    let frames = super::OUTPUT_WIDE_CROSSFADE_FRAMES;
    // 缓冲必须活到 `apply_output_declick` 返回之后：clang 里的临时 Vec 会在闭包
    // 返回时被释放，指针立刻变野指针（实测 STATUS_STACK_BUFFER_OVERRUN）。
    let mut first_left = vec![0.5_f32; frames];
    let mut first_right = vec![0.5_f32; frames];
    let mut first_planes = [first_left.as_mut_ptr(), first_right.as_mut_ptr()];
    let mut first = crate::audio_abi::AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: first_planes.as_mut_ptr(),
    };

    // 第一块：真首块（种类 4 = Raw，**我们自己算出来的内容**）。
    //
    // 【契约变了】旧实现"真首块一律原样输出"，理由只对**透传**成立（透传的样本就是
    // 宿主正在播的东西，它自己已经连续）。当第一块是我们算出来的内容时，它从哪一
    // 相位开始是任意的 —— 从零直接跳到块内波形就是一次标准的起播咔。现在它按
    // `OUTPUT_FIRST_BLOCK_FADE_FRAMES`（5 ms）淡入，之后保持满幅。
    owner.output_token[stream.index()].store(4, std::sync::atomic::Ordering::Release);
    unsafe {
        owner.apply_output_declick(
            stream,
            &mut crate::audio_abi::output_bus(&mut first),
            frames,
        )
    };
    assert!(
        first_left[0] < 0.05,
        "首块必须从零附近起（实测 {}）",
        first_left[0]
    );
    let fade = super::OUTPUT_FIRST_BLOCK_FADE_FRAMES;
    assert!(
        (first_left[fade - 1] - 0.5).abs() < 1e-3,
        "首块淡入必须在 {} 帧内到满幅（实测 {}）",
        fade,
        first_left[fade - 1]
    );
    assert_eq!(
        &first_left[fade..],
        &vec![0.5_f32; frames - fade][..],
        "淡入之后必须保持满幅"
    );

    // 第二块：换到 Processed（种类 2），内容也完全不同。
    let mut second_left = vec![1.0_f32; frames];
    let mut second_right = vec![1.0_f32; frames];
    let mut second_planes = [second_left.as_mut_ptr(), second_right.as_mut_ptr()];
    let mut second = crate::audio_abi::AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: second_planes.as_mut_ptr(),
    };
    owner.output_token[stream.index()].store(2, std::sync::atomic::Ordering::Release);
    unsafe {
        owner.apply_output_declick(
            stream,
            &mut crate::audio_abi::output_bus(&mut second),
            frames,
        )
    };
    // 开头必须还在旧值附近（从 0.5 走向 1.0），不能第一帧就是 1.0。
    assert!(
        second_left[0] < 0.9,
        "源切换的第一帧必须留在旧值附近（实测 {}）",
        second_left[0]
    );
    assert!(
        second_left[frames - 1] > 0.9,
        "淡化的最后一帧必须到达新值（实测 {}）",
        second_left[frames - 1]
    );
    // 等功率：中点两侧各 0.707。旧值 0.5、新值 1.0 ⇒ 中点应为
    // `0.5·cos + 1.0·sin` ≈ 1.06 —— **高于**线性混合的 0.75，这正是"没有能量凹陷"。
    let middle = second_left[frames / 2];
    let expected = 0.5 * std::f32::consts::FRAC_1_SQRT_2 + 1.0 * std::f32::consts::FRAC_1_SQRT_2;
    assert!(
        (middle - expected).abs() < 0.02,
        "中点必须落在等功率交叠区（期望 ≈ {expected:.3}，实测 {middle}）"
    );
    assert!(
        middle > 0.85,
        "等功率的中点必须显著高于线性混合的 0.75（实测 {middle}）"
    );
}

/// **本流从未去过咔、但上一轮停在另一种源上时，首块也要淡化。**
///
/// 【为什么单独一条】`primed_kind` 的语义是"本流已知的最后种类"。上一轮播放收在
/// `Raw`，`primed_kind` 停在 4；这一轮第一块就是 `Processed`（种类 2）——
/// `first_kind != kind` 分支必须触发淡化，而不是走"真首块原样输出"。
#[test]
fn a_carryover_source_kind_still_triggers_a_fade() {
    let owner = insert_owner();
    // 同上：首块淡入只在 Capture 播放通路上生效。
    record(&owner, 256);
    owner.sync_raw_tape();
    let stream = ProcessStream::Realtime;
    // 块长必须容得下首块的 5 ms 淡入带（否则"淡入之后满幅"这条断言无从成立）。
    let frames = super::OUTPUT_FIRST_BLOCK_FADE_FRAMES;
    let mut tail_left = vec![0.5_f32; frames];
    let mut tail_right = vec![0.5_f32; frames];
    let mut tail_planes = [tail_left.as_mut_ptr(), tail_right.as_mut_ptr()];
    let mut tail = crate::audio_abi::AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: tail_planes.as_mut_ptr(),
    };

    // 上一轮：输出过 Raw（种类 4），给 tail 留下 0.5。
    owner.output_token[stream.index()].store(4, std::sync::atomic::Ordering::Release);
    unsafe {
        owner.apply_output_declick(stream, &mut crate::audio_abi::output_bus(&mut tail), frames)
    };
    // 上一轮首块是 `Raw`（我们算出来的内容）⇒ 现在按 5 ms 淡入，之后满幅。
    let fade = super::OUTPUT_FIRST_BLOCK_FADE_FRAMES;
    assert!(
        tail_left[0] < 0.05,
        "首块必须从零附近起（实测 {}）",
        tail_left[0]
    );
    assert_eq!(
        &tail_left[fade..],
        &vec![0.5_f32; frames - fade][..],
        "淡入之后必须保持满幅"
    );

    // 这一轮：首块直接是 Processed（种类 2），内容 1.0。
    let mut left = vec![1.0_f32; frames];
    let mut right = vec![1.0_f32; frames];
    let mut planes = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut output = crate::audio_abi::AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: planes.as_mut_ptr(),
    };
    owner.output_token[stream.index()].store(2, std::sync::atomic::Ordering::Release);
    unsafe {
        owner.apply_output_declick(
            stream,
            &mut crate::audio_abi::output_bus(&mut output),
            frames,
        )
    };
    assert!(
        left[0] < 0.9,
        "上一轮停在另一种源上时，本轮首块必须淡化（实测 {}）",
        left[0]
    );
}

/// **透传的首块必须原样输出：那是宿主自己的信号，它已经连续。**
///
/// 【为什么这条必须与"首块淡入"并存】首块淡入只解决"我们自己算出来的内容从任意
/// 相位开始"。透传的样本就是宿主正在播的东西 —— 给它加淡入等于削掉宿主音频的前
/// 5 ms，而那既不是我们该做的事，也会让录制监听（`Recording`）少一截。
#[test]
fn a_passthrough_first_block_is_left_verbatim() {
    let owner = insert_owner();
    record(&owner, 256);
    owner.sync_raw_tape();
    let stream = ProcessStream::Realtime;
    let frames = 64;
    let mut left = vec![0.5_f32; frames];
    let mut right = vec![0.5_f32; frames];
    let mut planes = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut bus = crate::audio_abi::AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: planes.as_mut_ptr(),
    };
    // 种类 6 = `PassThrough`（宿主原声）。
    owner.output_token[stream.index()].store(6, std::sync::atomic::Ordering::Release);
    unsafe {
        owner.apply_output_declick(stream, &mut crate::audio_abi::output_bus(&mut bus), frames)
    };
    assert_eq!(left, vec![0.5_f32; frames], "透传首块必须逐样本原样输出");
}
/// **"透传宿主原声 → 处理结果"必须淡入，而不是把两段内容叠在一起。**
///
/// 【为什么与上一条不同】`PendingSynthesis` / `PassThrough` 输出的是宿主原声，
/// `Processed` 输出的是神经声码器结果。两者内容根本不同源，交叉淡化会把两段不同
/// 内容叠加（听感是"两声并发"）。那种场合改为对结果做一次线性淡入：旧信号置零后
/// `old * (1 - t) + current * t` 退化成 `current * t`。
#[test]
fn a_passthrough_to_processed_switch_fades_in_instead_of_crossfading() {
    let owner = insert_owner();
    let stream = ProcessStream::Realtime;
    let frames = super::OUTPUT_DECLICK_FRAMES;
    let mut host_left = vec![0.8_f32; frames];
    let mut host_right = vec![0.8_f32; frames];
    let mut host_planes = [host_left.as_mut_ptr(), host_right.as_mut_ptr()];
    let mut host = crate::audio_abi::AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: host_planes.as_mut_ptr(),
    };

    // 第一块：透传宿主原声（种类 5 = PendingSynthesis）。
    owner.output_token[stream.index()].store(5, std::sync::atomic::Ordering::Release);
    unsafe {
        owner.apply_output_declick(stream, &mut crate::audio_abi::output_bus(&mut host), frames)
    };
    assert_eq!(host_left, vec![0.8; frames], "透传首块原样输出");

    // 第二块：处理结果（种类 2），内容 0.3。
    let mut left = vec![0.3_f32; frames];
    let mut right = vec![0.3_f32; frames];
    let mut planes = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut output = crate::audio_abi::AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: planes.as_mut_ptr(),
    };
    owner.output_token[stream.index()].store(2, std::sync::atomic::Ordering::Release);
    unsafe {
        owner.apply_output_declick(
            stream,
            &mut crate::audio_abi::output_bus(&mut output),
            frames,
        )
    };

    // 淡入：不应出现"宿主原声 × (1-t) + 结果 × t"的叠加值。
    // 叠加会在 t≈0.5 处给出约 0.55，而纯淡入给出约 0.15。
    let mid = left[frames / 2];
    assert!(
        mid < 0.25,
        "透传到处理结果必须淡入而不是叠加（中点实测 {mid}）"
    );
    assert_eq!(
        left[frames - 1],
        0.3,
        "淡入结束必须精确落在新值上（实测 {}）",
        left[frames - 1]
    );
}
