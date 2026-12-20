use super::*;

const GAIN: fn(f32, f32) -> f32 = crate::renderer::common_params::compute_dyn_gain;

/// volume→dyn 的**最终效果等效**属性：转换前 `增益 = v`，转换后
/// `增益 = compute_dyn_gain(new_dyn, baseline)`，两者逐帧相等
/// （排除静音保护帧与钳制帧，两者在 convert_mix_frame_value 的文档中声明）。
#[test]
fn volume_to_dyn_is_effect_equivalent() {
    let baselines = [1.0f32, 0.5, 0.25, 0.8, 0.06];
    let volumes = [1.0f32, 0.5, 2.0, 0.0, 3.0];
    for baseline in baselines {
        for v in volumes {
            let (new_volume, new_dyn) = convert_mix_frame_value(
                MixConversionDirection::VolumeToDyn,
                Some(v),
                None,
                baseline,
            );
            assert_eq!(new_volume, 1.0, "源音量必须归位 1.0");
            let after = GAIN(new_dyn, baseline);
            if v * baseline <= 1.0 {
                // dyn 值域内（0..1）：最终效果必须逐帧等效。
                assert!(
                    (v - after).abs() < 1e-5,
                    "v={v} baseline={baseline} → dyn={new_dyn} gain={after}"
                );
            } else {
                // 超出 dyn 值域（v × baseline > 1.0 = 0 dBFS）：按文档化行为
                // 钳到 1.0 —— 等效性破缺是 convert_mix_frame_value 文档
                // 声明的已知边界（目标电平不允许表达"超过满量程"，
                // 那在播出去之前就会被削顶）。
                assert_eq!(new_dyn, 1.0, "v={v} baseline={baseline}");
                assert!(after < v, "钳制帧增益必须小于原音量");
            }
        }
    }
}

/// dyn→volume 的最终效果等效属性：转换前 `增益 = GAIN(target, baseline)`，
/// 转换后 `增益 = vol`。哨兵帧两端都是 1.0。
#[test]
fn dyn_to_volume_is_effect_equivalent() {
    let baselines = [1.0f32, 0.5, 0.25, 0.8];
    let targets = [1.0f32, 0.5, 2.0, 0.0];
    for baseline in baselines {
        for target in targets {
            let (new_volume, new_dyn) = convert_mix_frame_value(
                MixConversionDirection::DynToVolume,
                None,
                Some(target),
                baseline,
            );
            assert_eq!(new_dyn, crate::renderer::common_params::DYN_FOLLOW_ORIG);
            let before = GAIN(target, baseline);
            if before <= 2.0 {
                // 音量值域内（0..2）：最终效果必须逐帧等效。
                assert!(
                    (new_volume - before).abs() < 1e-5,
                    "target={target} baseline={baseline} → vol={new_volume} expected {before}"
                );
            } else {
                // 增益 > ×2（对安静段 +6 dB 以上的提升）：音量值域承载不了，
                // 按文档化行为钳到 2.0（响度回落 —— 这类帧应由动态承载）。
                assert_eq!(new_volume, 2.0, "target={target} baseline={baseline}");
            }
        }
    }
}

#[test]
fn dyn_to_volume_follows_floor_and_clamp() {
    // 换算结果 = 该帧的动态增益本身（`compute_dyn_gain`，唯一真源）。
    //
    // ⚠ 无内容（原声 ≤ 下限×0.5 = −66 dBFS）时增益已被"无内容淡出"压到 0 ——
    // 于是换算出的音量也是 0（而不是旧的"分母钳到下限 ⇒ t/下限 = 1000 ⇒ 钳到 2"）。
    // 这正是互转一致性的要求：把动态换成音量，听感必须不变。
    let floor = crate::renderer::common_params::DYN_SILENCE_FLOOR;
    let (vol, new_dyn) = convert_mix_frame_value(
        MixConversionDirection::DynToVolume,
        None,
        Some(1.0),
        floor * 0.5,
    );
    assert_eq!(vol, 0.0, "无内容帧（−66 dBFS 以下）换算后必须仍然不放大");
    assert_eq!(new_dyn, crate::renderer::common_params::DYN_FOLLOW_ORIG);

    // 下限处（有内容的下界）：增益 = 1/下限 = 上限 ×1000 → 被音量值域钳到 2。
    let (vol_at_floor, _) =
        convert_mix_frame_value(MixConversionDirection::DynToVolume, None, Some(1.0), floor);
    assert_eq!(vol_at_floor, 2.0);

    // 超出了值域：同样钳到 2（与 compute_dyn_gain 的增益保持一致）。
    let (vol, _) =
        convert_mix_frame_value(MixConversionDirection::DynToVolume, None, Some(1.0), 0.01);
    assert_eq!(vol, 2.0);
    // 与增益公式逐帧一致（互转的定义就是"等效"）。
    let gain = crate::renderer::common_params::compute_dyn_gain(1.0, 0.01);
    assert_eq!(vol, gain.min(2.0));
}

/// ★ 回归：真实素材的安静段必须能互转（门限曾是 −26 dBFS，误伤 −34…−55 dBFS）。
#[test]
fn dyn_to_volume_converts_quiet_content() {
    // −40 dBFS 的素材画了目标 0.5 → 需 ×50，被音量值域钳到 2.0
    //（等效性破缺属文档化边界），但**绝不能**被当成保护帧写 1.0。
    let (vol, _) =
        convert_mix_frame_value(MixConversionDirection::DynToVolume, None, Some(0.5), 0.01);
    assert_eq!(vol, 2.0, "安静内容必须参与换算，而非被当作保护帧");

    // 值域内的正常换算：−40 dBFS 画目标 0.01（= 原声）→ ×1。
    let (vol, _) =
        convert_mix_frame_value(MixConversionDirection::DynToVolume, None, Some(0.01), 0.01);
    assert!((vol - 1.0).abs() < 1e-6, "got {vol}");
}

#[test]
fn unset_frames_stay_unset() {
    // volume→dyn：volume 无数据的帧 → dyn 哨兵（沿用原声），绝不写 1.0
    // （那会把"未画"物化成"压平到参考电平"）。
    let (_, new_dyn) =
        convert_mix_frame_value(MixConversionDirection::VolumeToDyn, None, None, 0.7);
    assert_eq!(new_dyn, crate::renderer::common_params::DYN_FOLLOW_ORIG);
    // dyn→volume：哨兵帧 → 音量 1.0（原语义就是"不改变"）。
    let (new_volume, _) =
        convert_mix_frame_value(MixConversionDirection::DynToVolume, None, Some(-1.0), 0.7);
    assert_eq!(new_volume, 1.0);
    let (new_volume, _) =
        convert_mix_frame_value(MixConversionDirection::DynToVolume, None, None, 0.7);
    assert_eq!(new_volume, 1.0);
}

#[test]
fn range_conversion_keeps_frame_alignment() {
    // 基线只有 3 帧有效，选区 5 帧：后 2 帧为 `None`（不产出写入值）、
    // 计入 skipped，输出与输入逐帧对齐（长度恒等于 count）。
    // ★ 回归：跳帧曾写中性值（volume=1.0）—— DynToVolume 方向会把用户
    // 已有音量冲掉，"无变化"必须是不写，而不是写 1.0。
    let volume = vec![0.5f32, 1.5, 1.0, 1.0, 1.0];
    // 基线取 0.8（0 dBFS 以下）而非 2.0 —— 后者会让 1.0 × 2.0 撞上 dyn
    // 值域上限、被钳制，掩盖"逐帧换算"这一本测试真正要守护的性质。
    let dyn_orig = vec![1.0f32, 0.5, 0.8];
    let (v_out, d_out, skipped) = compute_mix_conversion_range(
        MixConversionDirection::VolumeToDyn,
        Some(&volume),
        None,
        &dyn_orig,
        0,
        5,
    );
    assert_eq!(v_out.len(), 5);
    assert_eq!(d_out.len(), 5);
    assert_eq!(skipped, 2);
    // 前 3 帧按基线换算。
    assert!((d_out[0].unwrap() - 0.5).abs() < 1e-6); // 0.5 × 1.0
    assert!((d_out[1].unwrap() - 0.75).abs() < 1e-6); // 1.5 × 0.5
    assert!((d_out[2].unwrap() - 0.8).abs() < 1e-6); // 1.0 × 0.8
    assert!(v_out[0].is_some() && v_out[1].is_some() && v_out[2].is_some());
    // 后 2 帧：基线缺失 → 不产出写入值（调用方不得写该帧）。
    assert_eq!(v_out[3], None);
    assert_eq!(v_out[4], None);
    assert_eq!(d_out[3], None);
    assert_eq!(d_out[4], None);
}

#[test]
fn gap_splitting_merge_writes_only_present_frames() {
    // 洞把一段切两个子段：None 帧（下标 1、3）不得出现在任何写段里。
    let values = vec![Some(1.0f32), None, Some(2.0), None, Some(3.0)];
    let mut writes: Vec<(usize, Vec<f32>)> = Vec::new();
    merge_write_segment_skipping_gaps(&mut writes, 10, &values);
    assert_eq!(writes.len(), 3);
    assert_eq!(writes[0], (10, vec![1.0]));
    assert_eq!(writes[1], (12, vec![2.0]));
    assert_eq!(writes[2], (14, vec![3.0]));

    // 首帧就是洞：子段从洞后开始。
    let mut writes: Vec<(usize, Vec<f32>)> = Vec::new();
    merge_write_segment_skipping_gaps(&mut writes, 10, &[None, Some(5.0), Some(6.0)]);
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0], (11, vec![5.0, 6.0]));

    // 尾帧是洞：段在洞前收口。
    let mut writes: Vec<(usize, Vec<f32>)> = Vec::new();
    merge_write_segment_skipping_gaps(&mut writes, 10, &[Some(7.0), None]);
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0], (10, vec![7.0]));

    // 全洞：什么都不写。
    let mut writes: Vec<(usize, Vec<f32>)> = Vec::new();
    merge_write_segment_skipping_gaps(&mut writes, 10, &[None, None]);
    assert!(writes.is_empty());
}

/// volume→dyn 超出 0 dBFS 的目标必须钳到 1.0（>1 会削顶，无意义）。
#[test]
fn volume_to_dyn_clamps_target_at_full_scale() {
    // 把一段安静素材（0.1）抬到 1.0 需要 ×10 → 目标 1.0，正好是天花板；
    // 再大的音量（2.0）也只能得到 1.0，不能写出削顶之外的目标电平。
    let (_, loud) =
        convert_mix_frame_value(MixConversionDirection::VolumeToDyn, Some(10.0), None, 0.1);
    assert_eq!(loud, 1.0);
    let (_, loud) =
        convert_mix_frame_value(MixConversionDirection::VolumeToDyn, Some(2.0), None, 0.8);
    assert_eq!(loud, 1.0, "1.6 的目标必须钳到满量程 1.0");
    // 值域内的正常换算不受影响。
    let (_, ok) =
        convert_mix_frame_value(MixConversionDirection::VolumeToDyn, Some(0.5), None, 0.8);
    assert!((ok - 0.4).abs() < 1e-6);
}

#[test]
fn range_conversion_dyn_to_volume_respects_sentinels() {
    // dyn 曲线：用户只画了 [0..2)，哨兵一帧、无数据一帧。
    let dyn_curve = vec![0.5f32, 2.0, -1.0];
    let dyn_orig = vec![1.0f32, 0.5, 0.5];
    let (v_out, d_out, skipped) = compute_mix_conversion_range(
        MixConversionDirection::DynToVolume,
        None,
        Some(&dyn_curve),
        &dyn_orig,
        0,
        3,
    );
    assert_eq!(skipped, 0);
    assert!((v_out[0].unwrap() - 0.5).abs() < 1e-6); // 0.5 / 1.0
    assert_eq!(v_out[1], Some(2.0)); // 2.0 / 0.5 = 增益 4 → 音量值域钳到 2
    assert_eq!(v_out[2], Some(1.0)); // 哨兵帧 → 不改变
    for d in d_out {
        assert_eq!(d, Some(crate::renderer::common_params::DYN_FOLLOW_ORIG));
    }
}

#[test]
fn merge_write_segments_adjacent_gap_and_overlap() {
    let mut writes: Vec<(usize, Vec<f32>)> = Vec::new();
    merge_write_segment(&mut writes, 0, &[1.0, 1.0]);
    merge_write_segment(&mut writes, 2, &[2.0, 2.0]); // 相接 → 拼接
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0], (0, vec![1.0, 1.0, 2.0, 2.0]));

    merge_write_segment(&mut writes, 10, &[3.0]); // 缝隙 → 新段（缝隙不写）
    assert_eq!(writes.len(), 2);
    assert_eq!(writes[1], (10, vec![3.0]));

    merge_write_segment(&mut writes, 9, &[9.0, 8.0]); // 回跳（不发生）→ 新段
    assert_eq!(writes.len(), 3);
    assert_eq!(writes[2], (9, vec![9.0, 8.0]));
}
