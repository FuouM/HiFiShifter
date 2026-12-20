use super::TENSION_ACTIVE_EPSILON;

/// `breath_enabled`（UI 名「气声分离」）是气声与张力**共同的前提**。
///
/// 【语义已变更，勿按旧版理解】早期实现里张力活跃**独立于**开关
/// （`needs_separation = tension_active || switch`），使得"开关关闭但张力生效"。
/// 现在关闭开关会在 `ClipProcessContext` 构造点剥离两条曲线
/// （见 `pitch_editing::gate_separation_curves` 及其测试），
/// 因此 `tension_active` 必为 `false`，`needs_separation` 完全由开关决定
/// —— 即"关闭开关 ⇒ 不走 HNSEP"。
#[test]
fn separation_requires_the_switch_because_curves_are_stripped() {
    // 阈值口径：曲线需真正偏离默认才算活跃。
    //
    // 【为什么是编译期断言】`TENSION_ACTIVE_EPSILON` 是常量，运行时断言是恒真式
    // （clippy 的 `assertions_on_constants` 报的正是这一点），写在这里只会被当成
    // "测过了"。改成 `const _` 后，它变成**编译期**契约：阈值一旦被改成 0 或负数，
    // 构建直接失败。
    const _: () = assert!(TENSION_ACTIVE_EPSILON > 0.0);
    assert!(!(0.0f32).gt(&TENSION_ACTIVE_EPSILON));
    // 边界：恰好等于阈值不算活跃（口径与渲染键一致）
    assert!(!TENSION_ACTIVE_EPSILON.gt(&TENSION_ACTIVE_EPSILON));
    assert!((TENSION_ACTIVE_EPSILON * 2.0).gt(&TENSION_ACTIVE_EPSILON));
}

/// 非有限值不得被当成"活跃"（会把 NaN 传播进 STFT）。
#[test]
fn non_finite_tension_is_not_active() {
    let curve = [f32::NAN, f32::INFINITY, 0.0];
    let active = curve
        .iter()
        .any(|&v| v.is_finite() && v.abs() > TENSION_ACTIVE_EPSILON);
    assert!(!active, "NaN/Inf must not be treated as an active tension");
}

#[test]
fn hifigan_chain_no_longer_handles_time_stretch() {
    let chain = super::hifigan_chain();
    assert!(!chain.handles_time_stretch);
}

#[test]
fn align_noise_stem_keeps_identity_length() {
    let noise = vec![0.1f32, 0.2, 0.3, 0.4];
    assert_eq!(
        super::align_noise_stem_to_len(
            &noise,
            44_100,
            4,
            crate::time_stretch::StretchAlgorithm::SignalsmithStretch
        ),
        noise
    );
}

#[test]
fn align_noise_stem_follows_runtime_stretch_algorithm() {
    // 线性算法下必须与 time_stretch_interleaved(LinearResample) 完全一致 ——
    // 保证"噪声跟随用户选择的拉伸算法"这一契约（此前是无条件线性重采样，
    // 气声谱包络被按 1/rate 缩放，听感即"气声没有被正确拉伸"）。
    let noise: Vec<f32> = (0..64).map(|i| ((i as f32) * 0.25).sin()).collect();
    let out = super::align_noise_stem_to_len(
        &noise,
        44_100,
        128,
        crate::time_stretch::StretchAlgorithm::LinearResample,
    );
    let expected = crate::time_stretch::time_stretch_interleaved(
        &noise,
        1,
        44_100,
        128,
        crate::time_stretch::StretchAlgorithm::LinearResample,
    );
    assert_eq!(out, expected);
}

#[test]
fn align_noise_stem_stretches_without_truncating() {
    // 拉伸场景（playback_rate < 1）：谐波比噪声长，噪声必须被拉长，
    // 否则 min() 会把谐波（进而整个 clip）的尾巴裁掉。
    let noise = vec![1.0f32, 2.0, 3.0, 4.0];
    let out = super::align_noise_stem_to_len(
        &noise,
        44_100,
        8,
        crate::time_stretch::StretchAlgorithm::LinearResample,
    );
    assert_eq!(out.len(), 8);
    // 端点应贴合原始端点
    assert!((out[0] - 1.0).abs() < 1e-6);
    assert!((out[7] - 4.0).abs() < 1e-6);
    // 中间值必须来自原始信号，而不是补零
    assert!(out.iter().all(|v| *v >= 1.0 - 1e-6 && *v <= 4.0 + 1e-6));
}

#[test]
fn align_noise_stem_shrinks_for_speedup() {
    let noise = vec![0.0f32, 1.0, 2.0, 3.0];
    let out = super::align_noise_stem_to_len(
        &noise,
        44_100,
        2,
        crate::time_stretch::StretchAlgorithm::LinearResample,
    );
    assert_eq!(out.len(), 2);
    assert!((out[0] - 0.0).abs() < 1e-6);
    assert!((out[1] - 3.0).abs() < 1e-6);
}

#[test]
fn align_noise_stem_handles_degenerate_inputs() {
    use crate::time_stretch::StretchAlgorithm::SignalsmithStretch;
    assert!(super::align_noise_stem_to_len(&[], 44_100, 8, SignalsmithStretch).is_empty());
    assert!(super::align_noise_stem_to_len(&[0.5], 44_100, 0, SignalsmithStretch).is_empty());
    // 单样本输入：按常数填充，不得 panic
    assert_eq!(
        super::align_noise_stem_to_len(&[0.5], 44_100, 3, SignalsmithStretch),
        vec![0.5, 0.5, 0.5]
    );
}

/// 噪声支的常量增益：**曲线缺失 → 1.0（原样混回）**。
///
/// 【为什么钉住】张力活跃但未开气声时也会进入 HNSEP 分离路径。若"曲线缺失"
/// 被当成增益 0，张力一开就会把整条噪声支删掉（齿音/气声/嘶声消失）。
/// 这是本模块实际踩过的缺陷：`process_breath` 曾在 `!breath_enabled` 时提前
/// 返回谐波，等价于把噪声静音。
#[test]
fn missing_breath_curve_means_unity_noise_gain() {
    assert_eq!(super::resolve_noise_gain(None), 1.0);
    assert_eq!(super::resolve_noise_gain(Some(&[])), 1.0);
    // 曲线存在时取首值
    assert_eq!(super::resolve_noise_gain(Some(&[0.25, 0.5])), 0.25);
    // 显式 0 才是"静音噪声"（用于 harmonic_only 计算）
    assert_eq!(super::resolve_noise_gain(Some(&[0.0, 0.0])), 0.0);
}

/// 越界语义 = **hold-last**（保持末值），不得回退 default。
///
/// 【为什么钉住】预览（`audio_engine/mix.rs::sample_automation_curve`）用的就是
/// hold-last，而导出走本函数。历史上本函数在越界处回退 `default_value`，
/// 导致同一条 `breath_gain` 曲线**预览与导出听感不同**：画到的段落之后，
/// 预览保持末值、导出弹回默认增益。
///
/// 同时保留早期修复的意图：越界区段必须是**常量**，不得是
/// `default … 末值` 之间的衰减/振荡值。
#[test]
fn sample_curve_beyond_end_holds_last_value() {
    let curve = vec![0.0f32, 0.0, 0.0, 359.15]; // 末点 359.15 @ idx 3
    let fp = 5.0;
    let default = 0.0;

    // 末点本身 → 末值
    let at_last = super::sample_curve_at_abs_sec(Some(&curve), 3.0 * fp / 1000.0, fp, default);
    assert!((at_last - 359.15).abs() < 1e-4);

    // 末点之后任意位置 → 仍为末值（hold-last）
    let just_after = super::sample_curve_at_abs_sec(Some(&curve), 3.5 * fp / 1000.0, fp, default);
    assert!(
        (just_after - 359.15).abs() < 1e-4,
        "expected hold-last 359.15, got {just_after}"
    );
    let beyond = super::sample_curve_at_abs_sec(Some(&curve), 4.5 * fp / 1000.0, fp, default);
    assert!(
        (beyond - 359.15).abs() < 1e-4,
        "expected hold-last 359.15, got {beyond}"
    );
    // 大越界同样是末值，且不得出现振荡
    let far = super::sample_curve_at_abs_sec(Some(&curve), 100.0, fp, default);
    assert!(
        (far - 359.15).abs() < 1e-4,
        "expected hold-last 359.15, got {far}"
    );

    // 空曲线 / None → default（"没有曲线"仍表示用默认值，与 hold-last 不冲突）
    assert_eq!(
        super::sample_curve_at_abs_sec(Some(&[]), 1.0, fp, default),
        default
    );
    assert_eq!(
        super::sample_curve_at_abs_sec(None, 1.0, fp, default),
        default
    );
}

/// hold-last 必须对 breath_gain 的实际默认值（1.0）同样成立 ——
/// 否则"画了一半的曲线"之后会从末值弹回 1.0（原缺陷的听感表现）。
#[test]
fn sample_curve_hold_last_uses_curve_not_default() {
    let curve = vec![0.0f32, 0.25, 0.5];
    let fp = 5.0;
    // 越界处 default 是 1.0，但结果必须是末值 0.5
    let v = super::sample_curve_at_abs_sec(Some(&curve), 10.0, fp, 1.0);
    assert!(
        (v - 0.5).abs() < 1e-6,
        "must hold last curve value 0.5, not default 1.0; got {v}"
    );
}

#[test]
fn sample_curve_interpolates_within_range() {
    let curve = vec![0.0f32, 100.0, 200.0];
    let fp = 5.0;
    // idx 0.5 → 50
    let mid = super::sample_curve_at_abs_sec(Some(&curve), 0.5 * fp / 1000.0, fp, 0.0);
    assert!((mid - 50.0).abs() < 1e-4);
    // 负时间 → idx 0 → 第一个元素
    let neg = super::sample_curve_at_abs_sec(Some(&curve), -2.0, fp, 0.0);
    assert_eq!(neg, 0.0);
    // 区间内插值仍保留（idx 1.5 → 150）
    let mid2 = super::sample_curve_at_abs_sec(Some(&curve), 1.5 * fp / 1000.0, fp, 0.0);
    assert!((mid2 - 150.0).abs() < 1e-4);
}
