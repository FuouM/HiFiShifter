use super::*;
use crate::state::SynthPipelineKind;

#[test]
fn common_mix_params_cover_all_algorithms() {
    assert_eq!(COMMON_MIX_PARAMS.len(), 3);
    for id in [VOLUME_PARAM_ID, PAN_PARAM_ID, DYN_PARAM_ID] {
        assert!(is_common_mix_param(id), "{id} 必须是算法无关参数");
    }
    // dyn 与 volume 语义不同量纲（volume = 乘性增益，可 >1 提升；
    // dyn = 绝对目标电平，>1 会削顶、无意义 → 值域收在 0..1），
    // 因此值域不同（volume 0..2 / dyn 0..1），互转必须做基线补偿
    // （见 commands/params.rs::convert_mix_param），不存在"纯搬迁无损"。
    let volume = match VOLUME_PARAM.kind {
        ParamKind::AutomationCurve {
            default_value,
            min_value,
            max_value,
            ..
        } => (default_value, min_value, max_value),
        _ => panic!("volume 必须是自动化曲线"),
    };
    let dyn_kind = match DYN_PARAM.kind {
        ParamKind::AutomationCurve {
            default_value,
            min_value,
            max_value,
            ..
        } => (default_value, min_value, max_value),
        _ => panic!("dyn 必须是自动化曲线"),
    };
    assert_eq!(volume, (1.0, 0.0, 2.0));
    assert_eq!(dyn_kind, (1.0, 0.0, 1.0));
}

/// ★ 契约：DYN 目标电平的解析只有一份实现。
///
/// 用 `dyn_resolved_target_at` 重建 `resolve_dyn_curves_for_audio` 的 `target`，
/// 守护「显示 == 播放」的前提（见该函数的说明）。
#[test]
fn dyn_target_resolution_is_single_sourced() {
    // 覆盖四种帧：哨兵 / 显式目标 / 显式静音 / 非有限。
    let user = [
        DYN_FOLLOW_ORIG,
        0.4,
        0.0,
        f32::NAN,
        -0.7, // 负值 = 同一个哨兵语义
    ];
    let baseline = [0.5f32, 0.25, 0.0, 0.8, 1.0];
    let audio = resolve_dyn_curves_for_audio(&user, Some(&baseline));
    for i in 0..user.len() {
        assert_eq!(
            audio.target[i],
            dyn_resolved_target_at(Some(user[i]), baseline[i]),
            "frame {i} 的解析必须与音频路径逐值一致"
        );
    }
    // 末帧留格：数组之外持有末值（与采样器一致）。
    assert_eq!(audio.target[user.len()], *baseline.last().unwrap());

    // 显式值原样返回，与基线无关（含"画静音"的 0）。
    assert_eq!(dyn_resolved_target_at(Some(0.75), 0.2), 0.75);
    assert_eq!(dyn_resolved_target_at(Some(0.0), 0.2), 0.0);
    // 未画 ⇒ 沿用原声。
    assert_eq!(dyn_resolved_target_at(None, 0.2), 0.2);
    assert_eq!(dyn_resolved_target_at(Some(DYN_FOLLOW_ORIG), 0.2), 0.2);
    assert_eq!(dyn_resolved_target_at(Some(f32::INFINITY), 0.2), 0.2);
}

/// 「未画」位图必须与目标电平解析同源：未画的帧必然解析成基线。
///
/// 反命题不成立（用户可以把目标恰好画在基线上），因此只断言单向蕴含。
#[test]
fn unset_bitmap_agrees_with_resolution() {
    let user = [DYN_FOLLOW_ORIG, 0.4, 0.0, f32::NAN, -0.7];
    let baseline = 0.3f32;
    for value in user {
        let is_unset = dyn_frame_is_unset(Some(value));
        let resolved = dyn_resolved_target_at(Some(value), baseline);
        if is_unset {
            assert_eq!(resolved, baseline, "未画帧必须沿用原声");
        }
    }
    assert!(dyn_frame_is_unset(None));
    assert!(!dyn_frame_is_unset(Some(0.0)), "画静音是显式目标，不是未画");
}

#[test]
fn pad_value_follows_orig_for_dyn() {
    let kind = SynthPipelineKind::WorldVocoder;
    assert_eq!(
        automation_curve_pad_value(kind, DYN_PARAM_ID),
        DYN_FOLLOW_ORIG
    );
    // 其它参数仍用描述符默认值。
    assert_eq!(automation_curve_pad_value(kind, VOLUME_PARAM_ID), 1.0);
    assert_eq!(automation_curve_pad_value(kind, PAN_PARAM_ID), 0.0);
    // 未知参数（无描述符）回退 0.0，与旧行为一致。
    assert_eq!(automation_curve_pad_value(kind, "no_such_param"), 0.0);
}

/// ★ 没有 clip 覆盖的帧，动态参数线的原始值必须是 0（静音），不是 1.0（0 dBFS）。
///
/// 旧口径把"这一帧没有基线"当成"回到描述符默认值"，于是空白区被画成一条
/// 凭空的满电平包络 —— 与同一段波形（静音直线）自相矛盾。
#[test]
fn no_content_frames_report_silence_as_the_original_level() {
    assert_eq!(DYN_NO_CONTENT_LEVEL, 0.0);
    let curve = [0.5f32, 0.0, -0.2, f32::NAN, 0.25];
    assert_eq!(dyn_orig_level_at(&curve, 0), 0.5);
    // 0 = 这一帧没有可听内容（没有 clip 覆盖 / clip 内静音）⇒ 原始值就是 0。
    assert_eq!(dyn_orig_level_at(&curve, 1), DYN_NO_CONTENT_LEVEL);
    assert_eq!(dyn_orig_level_at(&curve, 2), DYN_NO_CONTENT_LEVEL);
    assert_eq!(dyn_orig_level_at(&curve, 3), DYN_NO_CONTENT_LEVEL);
    assert_eq!(dyn_orig_level_at(&curve, 4), 0.25);
    // 曲线缺席 / 越界（分析未就绪、工程尾部之外）同样是"没有内容"。
    assert_eq!(dyn_orig_level_at(&[], 0), DYN_NO_CONTENT_LEVEL);
    assert_eq!(dyn_orig_level_at(&curve, 99), DYN_NO_CONTENT_LEVEL);
    // 旧口径（描述符默认值 1.0）会把空白区画成满电平 —— 明确禁止。
    assert_ne!(dyn_orig_level_at(&[], 0), 1.0);
}

/// ★ 回归：重采样 `dyn` 时**不得跨越哨兵**。
///
/// 触发路径是"锁定参数线"开启时的拉伸提交（`stretch_linked_params_in_root_range`
/// 的写入阶段）。通用线性插值会在「未画」哨兵与相邻的真实目标电平之间插出一串
/// 中间值；其中落进 `(0, target)` 的那些会被增益语义当成**显式目标电平**，
/// 于是原本未画的整段被静默地压成静音 —— 症状是"拖拽正常、松手后波形崩溃"。
#[test]
fn resample_dyn_keeps_unset_frames_unset() {
    // 两端各两个未画帧，中间四个显式目标（唯一显式值 = 0.5）。
    let values = [
        DYN_FOLLOW_ORIG,
        DYN_FOLLOW_ORIG,
        0.5,
        0.5,
        DYN_FOLLOW_ORIG,
        DYN_FOLLOW_ORIG,
    ];
    for target_len in [3usize, 6, 12, 24] {
        let out = resample_dyn_curve(&values, target_len);
        assert_eq!(out.len(), target_len);
        for (i, &value) in out.iter().enumerate() {
            assert!(
                value == DYN_FOLLOW_ORIG || (value - 0.5).abs() < 1e-6,
                "target_len={target_len} i={i}: 重采样产出了既非哨兵、也非\
                     已有显式目标的值 {value}（说明跨哨兵插值把未画帧物化了）"
            );
        }
    }
}

/// 两端都是显式目标时仍走常规线性插值（否则"不跨哨兵"就变成了"不插值"）。
#[test]
fn resample_dyn_still_interpolates_between_explicit_values() {
    let values = [0.2f32, 0.2, 0.8, 0.8];
    let out = resample_dyn_curve(&values, 9);
    assert!((out[0] - 0.2).abs() < 1e-6);
    assert!((out[8] - 0.8).abs() < 1e-6);
    // 中间必须出现严格介于两端之间的值（插值确实发生了）。
    assert!(
        out.iter().any(|&v| v > 0.2 + 1e-6 && v < 0.8 - 1e-6),
        "显式目标之间必须仍然线性插值，got {out:?}"
    );
    // 单调不减：插值不应制造反向折点。
    for pair in out.windows(2) {
        assert!(pair[1] + 1e-6 >= pair[0]);
    }
}

/// 全哨兵 / 空输入 / 单帧等退化情形。
#[test]
fn resample_dyn_degenerate_inputs() {
    let all_unset = [DYN_FOLLOW_ORIG; 8];
    for &v in &resample_dyn_curve(&all_unset, 5) {
        assert_eq!(v, DYN_FOLLOW_ORIG);
    }
    assert!(resample_dyn_curve(&[], 4)
        .iter()
        .all(|&v| v == DYN_FOLLOW_ORIG));
    assert!(resample_dyn_curve(&all_unset, 0).is_empty());
    // 单帧输入：无论目标长度如何都只有那一个值。
    let single = [0.4f32];
    assert!(resample_dyn_curve(&single, 4)
        .iter()
        .all(|&v| (v - 0.4).abs() < 1e-6));
}

/// 「未画」是**非数值**：非有限的输入同样按哨兵处理（不参与插值）。
#[test]
fn resample_dyn_treats_non_finite_as_unset() {
    let values = [f32::NAN, 0.5f32, 0.5, f32::INFINITY];
    let out = resample_dyn_curve(&values, 8);
    for &v in &out {
        assert!(
            v == DYN_FOLLOW_ORIG || (v - 0.5).abs() < 1e-6,
            "非有限输入不得被插值成显式目标，got {out:?}"
        );
    }
}

#[test]
fn dyn_gain_follows_orig_when_unset() {
    // 哨兵 → 增益 1.0（不做任何改变），无论原声多大。
    assert_eq!(compute_dyn_gain(DYN_FOLLOW_ORIG, 1.0), 1.0);
    assert_eq!(compute_dyn_gain(DYN_FOLLOW_ORIG, 0.2), 1.0);
    assert_eq!(compute_dyn_gain(-0.5, 0.2), 1.0);
}

#[test]
fn dyn_gain_is_target_over_orig() {
    // 目标 0.5 / 原声 1.0 = −6 dB。
    assert!((compute_dyn_gain(0.5, 1.0) - 0.5).abs() < 1e-6);
    // 目标 1.0 / 原声 0.5 = +6 dB。
    assert!((compute_dyn_gain(1.0, 0.5) - 2.0).abs() < 1e-6);
    // 目标 0.0 = 全静音。
    assert_eq!(compute_dyn_gain(0.0, 1.0), 0.0);
}

#[test]
fn dyn_gain_boosts_quiet_content_at_any_level() {
    // ★ 回归：真实素材的安静段必须被提升到**用户画的目标** —— 门限曾定在
    // −26 dBFS（0.05）而上限仅 ×4，两者叠加使轻声/气声/尾音
    // （−34…−58 dBFS）整体提不上去。
    for db in [-20.0f64, -26.0, -34.0, -40.0, -45.0, -55.0, -58.0] {
        let orig = 10f64.powf(db / 20.0) as f32;
        let target = 0.582f32; // −4.7 dBFS：用户实测的典型目标
        let gain = compute_dyn_gain(target, orig);
        // 目标必须**精确兑现**，而不是"能提升一点就行"——这正是 dyn 作为
        // 绝对目标电平的语义。
        assert!(
            (gain - target / orig).abs() < 1e-3,
            "{db} dBFS: 增益 {gain} != 目标/原声 {}",
            target / orig
        );
    }
}

#[test]
fn dyn_gain_stays_bounded_and_fades_below_the_floor() {
    // 下限之下：分母被钳到下限 ⇒ 增益有界；同时按"无内容"淡出 ——
    // 真静音（原声 0）时增益归 0（输出本来就是 0，与旧的 ×1000 等效），
    // 抖动级原声则被显著压低（见 `no_content_fade` 与下方专门用例）。
    assert_eq!(compute_dyn_gain(1.0, 0.0), 0.0);
    // 淡出过渡带 = [下限×0.5, 下限]（见 DYN_FADE_FLOOR_RATIO）：
    // 带内单调递增、带宽之下恒 0、带之上（= 下限）恢复满值并受上限钳制。
    assert_eq!(compute_dyn_gain(1.0, DYN_SILENCE_FLOOR * 0.5), 0.0);
    let mid = compute_dyn_gain(1.0, DYN_SILENCE_FLOOR * 0.75);
    assert!(
        mid > 0.0 && mid < DYN_MAX_GAIN,
        "带内应部分淡出，实测 {mid}"
    );
    assert_eq!(compute_dyn_gain(1.0, DYN_SILENCE_FLOOR), DYN_MAX_GAIN);
    // 提升被上限钳制（目标远超值域时也一样）。
    assert_eq!(
        compute_dyn_gain(DYN_MAX_GAIN * 2.0, DYN_SILENCE_FLOOR),
        DYN_MAX_GAIN
    );
    // 非有限输入不产生 NaN。
    assert_eq!(compute_dyn_gain(f32::NAN, 1.0), 1.0);
    assert_eq!(compute_dyn_gain(1.0, f32::INFINITY), 1.0);
}

/// ★ 伪影回归：增益必须关于原声**连续**。
///
/// 故障形态：旧实现写成"原声低于下限就拒绝放大（返回 1.0）"，增益在下限处
/// 有 1 → 目标/下限 的无限阶跃。近零原声段的逐帧基线值恰在下限附近抖动，
/// 相邻帧的增益便在 1 与上限之间跳变 —— 波形列高随之在"不可见"与"满高"
/// 之间随机切换，且随水平缩放（列合并哪些帧）改变位置，即用户报告的
/// "近零处拉大动态 + 水平缩放 → 随机伪影"。
///
/// 判据：跨越下限的密集采样点上，相邻增益的相对变化必须很小。
#[test]
fn dyn_gain_is_continuous_across_the_floor() {
    let target = 1.0f32;
    let mut prev: Option<f32> = None;
    let mut max_jump_ratio = 0.0f32;
    let mut max_jump_abs = 0.0f32;
    for k in 0..=2000 {
        // 从 下限×0.5 到 下限×2 密集采样（含跨越点）。
        let orig = DYN_SILENCE_FLOOR * 0.5 * (1.0 + k as f32 / 1000.0);
        let gain = compute_dyn_gain(target, orig);
        if let Some(p) = prev {
            if p > 0.0 && gain > 0.0 {
                let ratio = (gain / p).max(p / gain);
                max_jump_ratio = max_jump_ratio.max(ratio);
            }
            max_jump_abs = max_jump_abs.max((gain - p).abs());
        }
        prev = Some(gain);
    }
    // 【判据】步长极小 ⇒ 增益不允许出现"台阶"。淡出带宽收紧后（见
    // `DYN_FADE_FLOOR_RATIO`）斜率变陡，故此处断言**绝对跳变有界**（相对
    // 上限），而不是比率 —— 比率在增益趋近 0 的一侧会退化成无意义的大数。
    assert!(
        max_jump_abs < DYN_MAX_GAIN * 0.02,
        "增益在原声跨过下限时必须连续，实测最大相邻跳变 {max_jump_abs}（上限 {DYN_MAX_GAIN}）"
    );
    assert!(max_jump_ratio > 0.0);
}

#[test]
fn dyn_gain_protection_never_blocks_silence_request() {
    // ★ 回归：任何原声下画 0（静音）都必须真的静音 —— 包括无内容帧与真静音。
    let quiet = DYN_SILENCE_FLOOR * 0.5;
    assert_eq!(compute_dyn_gain(0.0, quiet), 0.0);
    assert_eq!(compute_dyn_gain(0.0, DYN_SILENCE_FLOOR * 0.99), 0.0);
    assert_eq!(compute_dyn_gain(0.0, 0.0), 0.0);
    assert_eq!(compute_dyn_gain(0.0, 1.0), 0.0);
    // 下限之内的衰减照常生效（0.002 → 0.004 的一半）。
    let half = compute_dyn_gain(0.002, 0.004);
    assert!((half - 0.5).abs() < 1e-6, "got {half}");
    // 下限之下：增益**有界**（分母钳到下限）且随原声**连续、单调**（无内容淡出）。
    // 旧实现让增益在下限之下"只由目标决定"（与原声完全无关），从而把抖动噪声底
    // 也按目标电平放大（−90 dB 原声 + 目标 0.5 → 输出 −36 dBFS，可闻嘶声）；
    // 现行实现改为按 smoothstep 淡出 —— 连续性（无台阶）这一目标不变，只是
    // 增益随原声平滑下降。
    let below_a = compute_dyn_gain(0.001, 0.001);
    let below_b = compute_dyn_gain(0.001, 0.0001);
    assert!(below_b < below_a, "无内容越彻底，增益应越小");
    // 连续性：在原声轴上一阶上采样，相邻取值的差有界（没有台阶）。
    let mut prev = compute_dyn_gain(0.001, 0.0);
    for step in 1..=200 {
        let orig = DYN_SILENCE_FLOOR * (step as f32 / 200.0);
        let cur = compute_dyn_gain(0.001, orig);
        assert!(
            (cur - prev).abs() < DYN_MAX_GAIN * 0.02,
            "下限附近增益出现台阶：{prev} → {cur}（原声 {orig}）"
        );
        prev = cur;
    }
}

/// ★ 用户报告的场景：原声基线 ≈ −90 dB（16bit 抖动量级）时把动态拉高，
/// 不得把噪声底放大成可闻嘶声。
#[test]
fn dyn_gain_does_not_amplify_dither_level_content() {
    let dither = 10f32.powf(-90.0 / 20.0); // ≈ 3.16e-5
    for target in [0.25f32, 0.5, 1.0] {
        let gain = compute_dyn_gain(target, dither);
        let out = dither * gain; // 输出电平（峰值尺度）
        let out_db = 20.0 * out.max(1e-12).log10();
        assert!(
            out_db < -60.0,
            "目标 {target} / 原声 −90 dB：输出电平 {out_db:.1} dBFS 应低于 −60 dBFS（不可闻）"
        );
    }
    // 有内容处不受影响：−40 dBFS（真实素材的轻声量级）照常兑现目标。
    let quiet_content = 10f32.powf(-40.0 / 20.0);
    assert!((compute_dyn_gain(0.5, quiet_content) - 0.5 / quiet_content).abs() < 1e-3);
    // 下限之上恒等于 目标/原声（未画帧即恒 1）。
    for db in [-60.0f32, -50.0, -30.0, -6.0] {
        let orig = 10f32.powf(db / 20.0);
        assert!((compute_dyn_gain(orig, orig) - 1.0).abs() < 1e-6);
    }
}

// ── 音频路径形态的曲线解析（相邻点咔哒声的修复）─────────────────

#[test]
fn resolve_keeps_edited_frames_and_resolves_unset_ones() {
    let curve = [DYN_FOLLOW_ORIG, 0.4, DYN_FOLLOW_ORIG, 0.0];
    let orig = [0.25, 0.25, 0.25, 0.25];
    let r = resolve_dyn_curves_for_audio(&curve, Some(&orig));
    // 目标长度 = 存储长度 + 1（末帧留一格缓冲，见函数说明 ③）。
    assert_eq!(r.target.len(), curve.len() + 1);
    assert_eq!(r.baseline.len(), orig.len());
    // 已画帧逐值不变（含"画静音"的 0 —— 那是显式目标，不是哨兵）。
    assert_eq!(r.target[1], 0.4);
    assert_eq!(r.target[3], 0.0);
    // 未画帧解析成该帧基线。
    assert_eq!(r.target[0], 0.25);
    assert_eq!(r.target[2], 0.25);
    // 解析后不含负值 —— 逐样本插值不可能穿过 0。
    assert!(r.target.iter().all(|v| *v >= 0.0));
}

#[test]
fn resolve_appends_one_frame_so_the_trailing_edge_ramps() {
    // 末尾留的一格取"该处分母"（基线之外按持有末值处理），于是编辑段收尾
    // 与内部交界等宽 —— 否则增益会从 T/原声 一步跳到 1（实测跳变 4.0）。
    let curve = [DYN_FOLLOW_ORIG, 0.5];
    let orig = [0.1, 0.1];
    let r = resolve_dyn_curves_for_audio(&curve, Some(&orig));
    assert_eq!(r.target.len(), 3);
    assert_eq!(r.target[2], 0.1);
    // 基线更短时，越界帧按持有末值（与采样器一致）：留的那一格取基线末值。
    let r2 = resolve_dyn_curves_for_audio(&curve, Some(&[0.2]));
    assert_eq!(r2.target[0], 0.2); // 未画帧 → 基线
    assert_eq!(r2.target[1], 0.5); // 已画帧 → 逐值不变
    assert_eq!(r2.target[2], 0.2); // 末帧留一格 → 该处分母（持有末值）
}

#[test]
fn resolve_keeps_the_baseline_raw_so_the_fade_can_fire() {
    // ⚠ 分母（原声基线）必须**保持原值**：`compute_dyn_gain` 用它同时作分母与
    // "有没有内容"的判据。曾经在这里下钳到下限，结果淡出的输入被抹平
    //（`淡出(max(原声,下限))` 恒为 1）—— 音频端继续 ×1000 放大抖动噪声底，
    // 而预览端用原始基线、看起来是对的。
    let quiet = 10f32.powf(-90.0 / 20.0); // ≈ 3.16e-5
    let r = resolve_dyn_curves_for_audio(&[0.5, DYN_FOLLOW_ORIG], Some(&[quiet, quiet]));
    assert_eq!(r.baseline[0], quiet, "基线不得被下钳");
    assert_eq!(r.target[1], quiet, "未画帧解析成该帧基线原值");
    // 于是淡出真的会触发：高目标 + 抖动级原声 ⇒ 输出电平不可闻。
    let gain = compute_dyn_gain(r.target[0], r.baseline[0]);
    let out_db = 20.0 * (quiet * gain).max(1e-12).log10();
    assert!(out_db < -60.0, "输出电平 {out_db:.1} dBFS 应低于 −60 dBFS");
    // 对照：若把基线提前下钳（旧写法），淡出失效 —— 这正是那条 bug 的形状。
    let floored_gain = compute_dyn_gain(0.5, quiet.max(DYN_SILENCE_FLOOR));
    let floored_out_db = 20.0 * (quiet * floored_gain).max(1e-12).log10();
    assert!(
        floored_out_db > -40.0,
        "对照值应当是可闻的（说明下钳确实会抹平淡出），实测 {floored_out_db:.1} dBFS"
    );
}

#[test]
fn an_all_unset_dyn_curve_is_a_byte_exact_bypass() {
    // 【为什么这是硬不变式】未画帧的解析规则是"目标 = 该帧基线"，于是整条曲线都
    // 没画时 DYN 会退化成 `no_content_fade(基线)` —— 一个由响度分析驱动的静音门。
    // 基线的 0 只表示"这一帧没分析到内容"（可能是窗口边界、方向、或分析未到位），
    // 拿它当增益 0 就会在有内容的帧上打出数字零。
    //
    // 用户没画 DYN ⇒ DYN 阶段必须对音频一点作用都没有，任何基线都不例外
    //（包括 0 与 NaN）。空平面就是这条语义的唯一表达：两个引擎都以
    //"曲线为空 ⇒ 增益 1.0"短路。
    for baseline in [1.0f32, 0.25, 0.0005, 0.0, f32::NAN] {
        let curve = [DYN_FOLLOW_ORIG; 4];
        let orig = [baseline; 4];
        let r = resolve_dyn_curves_for_audio(&curve, Some(&orig));
        assert!(r.target.is_empty(), "未画曲线必须解析成空目标平面");
        assert!(r.baseline.is_empty(), "未画曲线不应携带基线");
    }
}

#[test]
fn an_unset_frame_next_to_a_drawn_one_still_resolves_to_the_baseline() {
    // 交界连续性仍然要保留：只要曲线里有**一帧**画过，未画帧就必须解析成该帧基线，
    // 否则从已画值插值到 -1 哨兵会穿过 0（= 画静音）并产生硬跳。
    let curve = [DYN_FOLLOW_ORIG, 0.5, DYN_FOLLOW_ORIG];
    let orig = [0.2f32, 0.2, 0.2];
    let r = resolve_dyn_curves_for_audio(&curve, Some(&orig));
    assert_eq!(r.target[0], 0.2, "未画帧解析成基线");
    assert_eq!(r.target[1], 0.5, "已画帧原样");
    assert_eq!(r.target[2], 0.2, "未画帧解析成基线");
}

#[test]
fn resolve_handles_missing_and_short_baseline() {
    // 含一帧已画值：全线未画的曲线现在整体旁路（见上个用例），
    // 而"缺基线/基线过短"的语义要在真正会解析的那条路径上验证。
    let curve = [DYN_FOLLOW_ORIG, 0.4, DYN_FOLLOW_ORIG];
    let r_none = resolve_dyn_curves_for_audio(&curve, None);
    // 原声未知 → 未画帧解析值 0、基线为空；引擎侧据此直接退回增益 1（既有语义）。
    assert_eq!(r_none.target, vec![0.0, 0.4, 0.0, 0.0]);
    assert!(r_none.baseline.is_empty());
    let r_short = resolve_dyn_curves_for_audio(&curve, Some(&[0.5]));
    assert_eq!(r_short.target[0], 0.5);
    assert_eq!(r_short.baseline, vec![0.5]);
    // 越界帧按持有末值（与采样器一致），而不是回落到下限。
    assert_eq!(r_short.target[1], 0.4, "已画帧不被基线覆盖");
    assert_eq!(r_short.target[2], 0.5);
    assert_eq!(r_short.target[3], 0.5);
}

#[test]
fn resolve_treats_non_finite_as_unset() {
    // 非有限值在采样器里会让整段插值变成 NaN（增益恒 1）—— 与"未画"同义，
    // 故一并解析成基线，避免 NaN 污染相邻样本的斜坡。
    let curve = [f32::NAN, f32::INFINITY, 0.3];
    let orig = [0.2, 0.2, 0.2];
    let r = resolve_dyn_curves_for_audio(&curve, Some(&orig));
    assert_eq!(r.target[0], 0.2);
    assert_eq!(r.target[1], 0.2);
    assert_eq!(r.target[2], 0.3);
}
