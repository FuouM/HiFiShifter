use super::{apply_mix_automation, sample_automation_curve};
use crate::audio_engine::types::{EngineClip, EngineSnapshot, LiveGainRampState, ResampledStereo};
use std::sync::Arc;

#[test]
fn sample_clip_pcm_applies_take_channel_mode() {
    // 源 PCM：帧 i = [L=i/4, R=-i/4]（左右可分辨）。
    let mut pcm = Vec::new();
    for i in 0..4 {
        let f = i as f32;
        pcm.push(f / 4.0);
        pcm.push(-f / 4.0);
    }
    let mut clip = clip_with_dyn(None, None);
    clip.src = ResampledStereo {
        sample_rate: 44_100,
        frames: 4,
        pcm: Arc::new(pcm),
    };

    // Normal：原样。
    clip.channel_mode = hifishifter_kernel::channel_mode::TakeChannelMode::Normal;
    let (l, r) = super::sample_clip_pcm(&clip, 2, 2.0).unwrap();
    assert!((l - 0.5).abs() < 1e-6 && (r - (-0.5)).abs() < 1e-6);

    // Swap：平面互换。
    clip.channel_mode = hifishifter_kernel::channel_mode::TakeChannelMode::Swap;
    let (l, r) = super::sample_clip_pcm(&clip, 2, 2.0).unwrap();
    assert!((l - (-0.5)).abs() < 1e-6 && (r - 0.5).abs() < 1e-6);

    // MonoLeft：左平面复制。
    clip.channel_mode = hifishifter_kernel::channel_mode::TakeChannelMode::MonoLeft;
    let (l, r) = super::sample_clip_pcm(&clip, 2, 2.0).unwrap();
    assert!((l - 0.5).abs() < 1e-6 && (r - 0.5).abs() < 1e-6);

    // MonoRight：右平面复制。
    clip.channel_mode = hifishifter_kernel::channel_mode::TakeChannelMode::MonoRight;
    let (l, r) = super::sample_clip_pcm(&clip, 2, 2.0).unwrap();
    assert!((l - (-0.5)).abs() < 1e-6 && (r - (-0.5)).abs() < 1e-6);

    // MonoMix：两平面均值。
    clip.channel_mode = hifishifter_kernel::channel_mode::TakeChannelMode::MonoMix;
    let (l, r) = super::sample_clip_pcm(&clip, 2, 2.0).unwrap();
    assert!(l.abs() < 1e-6 && r.abs() < 1e-6);
}

fn clip_with_curves(volume_curve: Option<Vec<f32>>) -> EngineClip {
    let mut clip = clip_with_dyn(None, None);
    clip.volume_curve = volume_curve.map(Arc::new);
    clip
}

/// 构造一个只关心动态曲线的 clip（其余曲线全为 None）。
fn clip_with_dyn(dyn_curve: Option<Vec<f32>>, dyn_orig: Option<Vec<f32>>) -> EngineClip {
    let pcm = Arc::new(vec![1.0f32; 8]);
    EngineClip {
        clip_id: "clip-a".to_string(),
        track_id: "track-a".to_string(),
        start_frame: 0,
        length_frames: 4,
        src: ResampledStereo {
            sample_rate: 44_100,
            frames: 4,
            pcm,
        },
        src_start_frame: 0,
        src_end_frame: 4,
        reversed: false,
        channel_mode: hifishifter_kernel::channel_mode::TakeChannelMode::Normal,
        playback_rate: 1.0,
        local_src_offset_frames: 0,
        repeat: false,
        loop_anchor_frame: None,
        fade_in_frames: 0,
        fade_out_frames: 0,
        fade_in_lut: None,
        fade_out_lut: None,
        gain: 1.0,
        rendered_pcm: None,
        breath_noise_pcm: None,
        breath_curve: None,
        breath_curve_frame_period_ms: 5.0,
        volume_curve: None,
        volume_curve_frame_period_ms: 5.0,
        pan_curve: None,
        pan_curve_frame_period_ms: 5.0,
        dyn_curve: dyn_curve.map(Arc::new),
        dyn_orig_curve: dyn_orig.map(Arc::new),
        dyn_curve_frame_period_ms: 5.0,
        needs_synthesis: false,
    }
}

#[test]
fn volume_curve_scales_mixed_output() {
    // 曲线第 0 帧为 0.5：0 号样本必须被压到一半。
    let clip = clip_with_curves(Some(vec![0.5f32]));
    let (l, r) = apply_mix_automation(&clip, 0, 1.0, 1.0);
    assert!((l - 0.5).abs() < 1e-6, "left got {l}");
    assert!((r - 0.5).abs() < 1e-6, "right got {r}");
}

#[test]
fn missing_volume_curve_is_unity() {
    let clip = clip_with_curves(None);
    let (l, _r) = apply_mix_automation(&clip, 0, 1.0, 1.0);
    assert!((l - 1.0).abs() < 1e-6, "left got {l}");
}

#[test]
fn volume_curve_samples_at_timeline_absolute_frame() {
    // 曲线按**绝对时间**索引：fp=5ms → 每秒 200 帧。
    // 断言采样索引随绝对时间线性推进（而非 clip 局部时间）。
    let curve = vec![0.0f32, 1.0, 2.0, 3.0, 4.0];
    let at = |abs_frame: u64| sample_automation_curve(Some(&curve), abs_frame, 44_100, 5.0, 1.0);
    assert!(at(0) < 1e-6, "abs 0s reads curve frame 0");
    // 1ms = 44.1 样本 → 曲线帧 0.2
    assert!((at(44) - 0.2).abs() < 0.05, "got {}", at(44));
    // 5ms = 220.5 样本 → 曲线帧 1
    assert!((at(220) - 1.0).abs() < 0.05, "got {}", at(220));
    // 曲线末尾之后保持末值（不回落到 default）
    assert!((at(44_100) - 4.0).abs() < 1e-6, "got {}", at(44_100));
}

#[test]
fn dyn_gain_is_target_over_original() {
    // 目标 0.5 / 原声 1.0 → 增益 0.5。
    let clip = clip_with_dyn(Some(vec![0.5f32]), Some(vec![1.0f32]));
    let (l, r) = apply_mix_automation(&clip, 0, 1.0, 1.0);
    assert!((l - 0.5).abs() < 1e-6, "left got {l}");
    assert!((r - 0.5).abs() < 1e-6, "right got {r}");
}

#[test]
fn dyn_gain_boosts_quiet_frames() {
    // 原声只有 0.25、目标 1.0 → +12 dB（×4），这是"抬安静段"的核心场景。
    let clip = clip_with_dyn(Some(vec![1.0f32]), Some(vec![0.25f32]));
    let (l, _r) = apply_mix_automation(&clip, 0, 1.0, 1.0);
    assert!((l - 4.0).abs() < 1e-6, "left got {l}");
}

/// ★ 回归：真实素材的安静段必须被提升到**用户画的目标**（门限曾是 −26 dBFS、
/// 上限曾仅 ×4，两者叠加使安静段"怎么编辑都提不上去"）。
#[test]
fn dyn_gain_boosts_very_quiet_content() {
    // −40 dBFS（0.01）画目标 −4.7 dBFS（0.582）→ 需 ×58.2，必须精确兑现。
    let clip = clip_with_dyn(Some(vec![0.582f32]), Some(vec![0.01f32]));
    let (l, _r) = apply_mix_automation(&clip, 0, 1.0, 1.0);
    assert!(
        (l - 58.2).abs() < 0.1,
        "安静段必须被精确提升到目标（×58.2），实测 {l}"
    );

    // −55 dBFS（0.00178）→ 需 ×327，同样必须兑现（上限只是数值兜底）。
    let clip = clip_with_dyn(Some(vec![0.582f32]), Some(vec![0.00178f32]));
    let (l, _r) = apply_mix_automation(&clip, 0, 1.0, 1.0);
    assert!((l - 327.0).abs() < 1.0, "实测 {l}");

    // 上限的确切位置：从下限兑现到值域顶端。
    assert_eq!(
        hifishifter_kernel::renderer::common_params::DYN_MAX_GAIN,
        1.0 / hifishifter_kernel::renderer::common_params::DYN_SILENCE_FLOOR
    );
}

#[test]
fn dyn_follow_orig_sentinel_is_unity() {
    // 哨兵（负值）= 沿用原声 → 增益 1.0，即便原声很小。
    let clip = clip_with_dyn(
        Some(vec![
            hifishifter_kernel::renderer::common_params::DYN_FOLLOW_ORIG,
        ]),
        Some(vec![0.0001f32]),
    );
    let (l, _r) = apply_mix_automation(&clip, 0, 1.0, 1.0);
    assert!((l - 1.0).abs() < 1e-6, "left got {l}");
}

/// ★ 相邻点交界咔哒声回归（三类不连续一起钉住）。
///
/// 这是最常见的编辑形态（在一条连续曲线的**中途**画一段），因此交界在整条
/// 轨道上成对出现。引擎逐 PCM 样本在相邻帧之间线性插值，而存储形态的动态
/// 曲线对未画帧存的是 `DYN_FOLLOW_ORIG`（−1）哨兵 —— 一个**非数值**。把它
/// 交给插值会制造三类不连续（详见 `resolve_dyn_curves_for_audio`）：
///
/// ① 穿过 0 → 掉到静音（0 = 画静音）；② 分子/分母下钳速率不一致 → 先冲高
/// 再塌陷；③ 曲线末尾之外回落哨兵 → 增益硬跳（用户报告的"前帧已编辑、后帧
/// 未编辑"就是它：动态数组的长度 = 最后写入帧 + 1，笔画结尾的下一帧即数组
/// 之外）。
///
/// 未解析的曲线必须出现①的跌落（解析存在的理由）；解析后必须：不跌落、
/// 过交界**单调**（不得冲高再塌陷）、且正常基线下相邻样本变化极小。
#[test]
fn dyn_sentinel_boundary_must_stay_continuous() {
    use hifishifter_kernel::renderer::common_params::{
        resolve_dyn_curves_for_audio, DYN_FOLLOW_ORIG,
    };

    // 44.1 kHz + 5 ms 帧周期 ⇒ 一帧 ≈ 220.5 个样本。
    let last_sample = 662u64;
    let gain_at = |clip: &EngineClip, frame: u64| apply_mix_automation(clip, frame, 1.0, 1.0).0;
    let gains_of = |stored: &[f32], baseline: &[f32]| -> Vec<f32> {
        let r = resolve_dyn_curves_for_audio(stored, Some(baseline));
        let clip = clip_with_dyn(Some(r.target), Some(r.baseline));
        (0..=last_sample).map(|f| gain_at(&clip, f)).collect()
    };

    // ① 未解析（存储形态直接交给引擎）：出现"掉到静音"的跌落。
    let raw = clip_with_dyn(Some(vec![0.5, DYN_FOLLOW_ORIG]), Some(vec![0.1, 0.1]));
    let raw_min = (0..=last_sample)
        .map(|f| gain_at(&raw, f))
        .fold(f32::INFINITY, f32::min);
    assert!(
        raw_min < 0.05,
        "未解析的哨兵曲线在交界处本应出现掉音跌落（这正是咔哒声的根因），实测最小增益 {raw_min}"
    );

    // ② 解析后，交界两侧都必须满足"不跌落 + 单调"。
    // 覆盖：编辑→未编辑（正常基线）、编辑→未编辑（后帧静音）、
    //       编辑延续到曲线末尾之外（③的场景）。
    let cases: Vec<(&str, Vec<f32>, Vec<f32>, bool)> = vec![
        (
            "编辑→未编辑（正常基线）",
            vec![DYN_FOLLOW_ORIG, 0.5, DYN_FOLLOW_ORIG],
            vec![0.1, 0.1, 0.1],
            true,
        ),
        (
            "编辑→未编辑（后帧静音）",
            vec![DYN_FOLLOW_ORIG, 0.5, DYN_FOLLOW_ORIG],
            vec![0.1, 0.1, 0.0],
            false,
        ),
        (
            "编辑延到曲线末尾之外",
            vec![DYN_FOLLOW_ORIG, 0.5],
            vec![0.1, 0.1],
            true,
        ),
    ];
    for (label, stored, baseline, expect_smooth) in cases {
        let gains = gains_of(&stored, &baseline);
        assert!(
            (gains[0] - 1.0).abs() < 1e-6,
            "{label}：未画帧增益仍应为 1，实测 {}",
            gains[0]
        );
        if expect_smooth {
            // 基线有内容：交界处不得跌落。
            let min_gain = gains.iter().cloned().fold(f32::INFINITY, f32::min);
            assert!(min_gain > 0.5, "{label}：不得跌落，实测最小增益 {min_gain}");
        } else {
            // 基线是静音（无内容）：**收尾那一格**应当是单调淡出到静音 ——
            // 而不是旧的"先掉到 0 再弹回"。逐样本单调即可区分两者。
            // （只取收尾格：起始格是编辑的起笔，本来就应当上升。）
            let tail: Vec<f32> = gains[220..=441].to_vec();
            // ① 不得"冲高再塌陷"：峰值只允许比起点高一个可忽略的量
            //    （旧实现会先多涨 ≈20% 再崩，那是下钳折点的特征）。
            let tail_max = tail.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
            assert!(
                tail_max <= tail[0] + 0.05,
                "{label}：无内容收尾不得冲高，起点 {} 峰值 {tail_max}",
                tail[0]
            );
            // ② 粗粒度上必须单调不增（真正的淡出）。取每 22 个样本一点：
            //    分母穿过下限时增益会有一个很窄的"拐点"（母数与分母同向趋零，
            //    见 DYN_SILENCE_FLOOR 的说明，修复前就存在），但**整体形状**
            //    必须是单调下降 —— 旧实现的"先冲高 20% 再崩"会在这里露馅。
            let coarse: Vec<f32> = tail.iter().step_by(22).cloned().collect();
            for pair in coarse.windows(2) {
                assert!(
                    pair[1] <= pair[0] + 0.05,
                    "{label}：无内容收尾必须整体单调淡出，实测 {} → {}",
                    pair[0],
                    pair[1]
                );
            }
            // ③ 末态是静音（无内容 ⇒ 不再放大噪声底）—— 见下方统一断言。
        }
        if expect_smooth {
            // 基线有内容：收尾必须回到未画帧的增益 1，且相邻样本变化极小。
            let tail: Vec<f32> = gains[220..=441].to_vec();
            let tail_max = tail.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
            assert!(
                tail_max <= tail[0] + 0.1,
                "{label}：收尾不得冲高，起点 {} 峰值 {tail_max}",
                tail[0]
            );
            assert!(
                (tail[tail.len() - 1] - 1.0).abs() < 1e-3,
                "{label}：收尾应回到未画帧的增益 1，实测 {}",
                tail[tail.len() - 1]
            );
            let max_jump = gains
                .windows(2)
                .map(|p| (p[1] - p[0]).abs())
                .fold(0.0f32, f32::max);
            assert!(
                max_jump < 0.05,
                "{label}：解析后相邻样本增益变化应极小，实测 {max_jump}"
            );
        } else {
            // 基线是静音（无内容）：收尾淡出到静音 —— 末态是 0（不再放大噪声底），
            // 整体形状单调下降（见上面的粗粒度断言）。
            let tail: Vec<f32> = gains[220..=441].to_vec();
            assert!(
                *tail.last().unwrap() < 1e-3,
                "{label}：无内容收尾末态应为静音，实测 {}",
                tail[tail.len() - 1]
            );
        }
    }

    // ③ 末尾之外：留的那一格让"编辑收尾"有一格过渡，增益因此不再硬跳。
    let with_tail = gains_of(&[DYN_FOLLOW_ORIG, 0.5], &[0.1, 0.1]);
    let jumps_after_end: f32 = with_tail[441..]
        .windows(2)
        .map(|p| (p[1] - p[0]).abs())
        .fold(0.0, f32::max);
    assert!(
        jumps_after_end < 0.05,
        "曲线末尾之外不得出现增益硬跳，实测 {jumps_after_end}"
    );
}

#[test]
fn dyn_missing_orig_curve_is_unity() {
    // 分析未就绪（无基线）时不得放大：增益必须是 1.0，而不是 目标/兜底。
    let clip = clip_with_dyn(Some(vec![1.0f32]), None);
    let (l, _r) = apply_mix_automation(&clip, 0, 1.0, 1.0);
    assert!((l - 1.0).abs() < 1e-6, "left got {l}");
}

/// ★★ 端到端守卫（此前缺失）：**经过装配期**（`resolve_dyn_curves_for_audio`）之后，
/// −90 dB 原声处拉高动态仍必须不可闻。
///
/// 为什么必须有这一条：单测若自己构造 clip（直接给原始基线），就绕过了装配期 ——
/// 而"装配期把基线预先下钳到下限"正好会让 `compute_dyn_gain` 的**无内容淡出**
/// 失效（淡出(max(原声,下限)) 恒为 1）⇒ 音频端继续 ×1000 放大噪声底，而预览端
/// 用原始基线算所以看起来是对的。那种分叉只有经过装配期的测试才能拦住。
#[test]
fn dyn_gain_stays_inaudible_at_dither_level_through_assembly() {
    use hifishifter_kernel::renderer::common_params::{
        resolve_dyn_curves_for_audio, DYN_FOLLOW_ORIG,
    };

    let dither = 10f32.powf(-90.0 / 20.0);
    for target in [0.25f32, 0.5, 1.0] {
        // 用户把 −90 dB 处的动态拉高：存储曲线里该帧是已画值，其余未画。
        let stored = vec![DYN_FOLLOW_ORIG, target, DYN_FOLLOW_ORIG];
        let baseline = vec![dither, dither, dither];
        let r = resolve_dyn_curves_for_audio(&stored, Some(&baseline));
        let clip = clip_with_dyn(Some(r.target), Some(r.baseline));
        // 第 1 帧（已画）与相邻帧（未画）都要检查。
        for frame in [0u64, 220, 441] {
            let gain = apply_mix_automation(&clip, frame, 1.0, 1.0).0;
            let out_db = 20.0 * (dither * gain).max(1e-12).log10();
            assert!(
                out_db < -60.0,
                "目标 {target} / 样本 {frame}：−90 dB 处输出电平 {out_db:.1} dBFS 应低于 −60 dBFS"
            );
        }
    }
}

/// ★ 无内容帧不得把噪声底放大成可闻嘶声（用户报告：原声 ≈ −90 dB 处拉高动态）。
///
/// 旧实现把下限之下的增益固定为 `目标/下限`（可达 ×1000）—— 分母"界定无内容"
/// 的初衷是**有界**，但 −90 dB 抖动 ×500 仍会把噪声底抬到 −36 dBFS（清楚可闻）。
/// 现行实现按 smoothstep 淡出，输出电平随原声一并下降。
#[test]
fn dyn_gain_fades_out_contentless_noise_floor() {
    // −90 dB（16bit 抖动量级）原声，用户把目标拉高：
    for target in [0.25f32, 0.5, 1.0] {
        let clip = clip_with_dyn(Some(vec![target]), Some(vec![3.162_277_7e-5]));
        let (l, _r) = apply_mix_automation(&clip, 0, 1.0, 1.0);
        // `l` 就是该帧的"输出电平/原声"之比乘上输入 1.0，即增益；
        // 我们真正关心的是**输出电平** = 原声 × 增益。
        let out_db = 20.0 * (3.162_277_7e-5 * l).max(1e-12).log10();
        assert!(
            out_db < -60.0,
            "目标 {target} 时 −90 dB 处的输出电平 {out_db:.1} dBFS 应低于 −60 dBFS"
        );
    }
    // 有内容处不受影响：−40 dBFS 的轻声照常兑现目标（×50 → 0.5）。
    let quiet = 10f32.powf(-40.0 / 20.0);
    let clip = clip_with_dyn(Some(vec![0.5]), Some(vec![quiet]));
    let (l, _r) = apply_mix_automation(&clip, 0, 1.0, 1.0);
    assert!(
        (l - 0.5 / quiet).abs() < 0.5,
        "轻声处应照常放大到目标，实测增益 {l}"
    );
}

#[test]
fn dyn_and_volume_multiply() {
    // 两个参数是独立乘性增益：0.5（音量）× 2.0（动态）= 1.0。
    let mut clip = clip_with_dyn(Some(vec![1.0f32]), Some(vec![0.5f32]));
    clip.volume_curve = Some(Arc::new(vec![0.5f32]));
    clip.volume_curve_frame_period_ms = 5.0;
    let (l, _r) = apply_mix_automation(&clip, 0, 1.0, 1.0);
    assert!((l - 1.0).abs() < 1e-6, "left got {l}");
}

/// 末点污染回归：曲线越界后必须回落到"沿用原声"，而不是持有末值。
///
/// 用户只在开头画了一个目标电平 2.0，后续所有音频都不该被它影响。
/// 若采样器持有末值，越界帧会持续算 `2.0 / dyn_orig(帧)`，
/// 把整段后续音频强行拉到同一个目标电平 —— 这是历史上共振峰参数
/// 出现过的同类 bug（见 `renderer/chain.rs::sample_curve_at_abs_sec`）。
#[test]
fn dyn_curve_beyond_last_point_does_not_pollute() {
    // 曲线只有 1 帧：第 0 帧目标 2.0。
    let clip = clip_with_dyn(Some(vec![2.0f32]), Some(vec![1.0f32]));
    // 第 0 帧（曲线内）：2.0 / 1.0 = ×2。
    let (l, _r) = apply_mix_automation(&clip, 0, 1.0, 1.0);
    assert!((l - 2.0).abs() < 1e-6, "曲线内应生效，got {l}");
    // 越界帧：曲线只有 1 帧 = 5ms = 220.5 采样 @44.1k，
    // 因此 >221 帧才算真正越界。
    for frame in [221u64, 300, 1_000, 44_100] {
        let (l, _r) = apply_mix_automation(&clip, frame, 1.0, 1.0);
        assert!((l - 1.0).abs() < 1e-6, "帧 {frame} 被末点污染，got {l}");
    }
}

/// 末元素自身的保持区间仍应生效：`[len-1, len)` 内取末值。
///
/// 与共振峰修复的边界约定一致（chain.rs 的测试同样断言了这一点）：
/// 越界判定是 `idx >= len`，不是 `idx > len-1`。
#[test]
fn dyn_curve_last_element_holds_within_its_own_frame() {
    // 曲线 4 帧，末值 2.0；帧周期 5ms → 末点覆盖 [15ms, 20ms)。
    let clip = clip_with_dyn(Some(vec![1.0f32, 1.0, 1.0, 2.0]), Some(vec![1.0f32; 4]));
    let sr = clip.src.sample_rate;
    // 末点处（含插值邻域）应接近 2.0：曲线是 [1,1,1,2]，故 idx 3.0 处
    // 恰为 2.0，而 idx 2.5~3.0 之间是 1→2 的插值过渡。
    let (l, _r) = apply_mix_automation(&clip, (0.015 * sr as f64) as u64, 1.0, 1.0);
    assert!((l - 2.0).abs() < 0.05, "末点处应生效，got {l}");
    // idx 3.5 → 17.5ms（保持区间内，无下一元素可插值 → 恒为末值 2.0）
    let (l, _r) = apply_mix_automation(&clip, (0.0175 * sr as f64) as u64, 1.0, 1.0);
    assert!((l - 2.0).abs() < 1e-6, "末点保持区间内应生效，got {l}");
    // idx 4.5 → 22.5ms（越界）→ no-op
    let (l, _r) = apply_mix_automation(&clip, (0.0225 * sr as f64) as u64, 1.0, 1.0);
    assert!((l - 1.0).abs() < 1e-6, "越界后不得污染，got {l}");
}

/// 冻结时的淡出必须从"上一块尾部"起步并收到 0 —— 硬切到静音就是爆音。
#[test]
fn hold_tail_fade_out_ramps_to_silence_without_a_step() {
    let frames = 16usize;
    // 上一块：恒定 1.0
    let prev = vec![1.0f32; frames * 2];
    let mut hold = Vec::new();
    super::record_hold_tail(&prev, &mut hold, 8);
    assert_eq!(hold.len(), 8 * 2, "只保留尾部 8 帧");

    let mut scratch = vec![0.0f32; frames * 2];
    super::apply_hold_tail_fade_out(&mut scratch, &hold, true);

    // 首样本接近 1（不是 0），末样本接近 0：整段是斜坡而非台阶。
    assert!(
        scratch[0] > 0.9,
        "淡出必须从已播出的电平起步: {}",
        scratch[0]
    );
    assert!(scratch[7 * 2].abs() < 0.2, "斜坡末端应接近 0");
    // 斜坡之后保持静音
    assert!(scratch[8 * 2..].iter().all(|v| *v == 0.0));
    // 单调淡出
    for f in 0..7 {
        assert!(scratch[f * 2] >= scratch[(f + 1) * 2]);
    }
}

/// 无历史（首次冻结）时不得写入任何东西 —— scratch 已是静音。
#[test]
fn hold_tail_is_ignored_when_invalid() {
    let mut scratch = vec![0.0f32; 8];
    super::apply_hold_tail_fade_out(&mut scratch, &[1.0, 1.0], false);
    assert!(scratch.iter().all(|v| *v == 0.0));
}

/// 恢复淡入从 0 爬到 1，并在斜坡走完后返回 0（调用方据此清除状态，
/// 否则下一个块会再从 0 淡入一次）。
#[test]
fn resume_fade_in_ramps_up_then_reports_completion() {
    let total = 8usize;
    let mut scratch = vec![1.0f32; 4 * 2];
    let done = super::apply_resume_fade_in(&mut scratch, 0, total);
    assert_eq!(done, 4, "斜坡尚未走完");
    assert!(scratch[0] < 0.2, "首样本必须从接近静音起步: {}", scratch[0]);
    assert!(scratch[3 * 2] > scratch[0]);

    let mut scratch2 = vec![1.0f32; 4 * 2];
    let done2 = super::apply_resume_fade_in(&mut scratch2, 4, total);
    assert_eq!(done2, 0, "走完必须报 0");
    assert!((scratch2[3 * 2] - 1.0).abs() < 1e-6);
}

/// 交叉淡化总长按采样率换算，不再是与采样率无关的固定 256 帧。
#[test]
fn crossfade_length_scales_with_sample_rate() {
    assert_eq!(super::ms_to_frames(super::SNAPSHOT_XFADE_MS, 44_100), 882);
    assert_eq!(super::ms_to_frames(super::SNAPSHOT_XFADE_MS, 48_000), 960);
    // 极端输入不得产生 0 长度斜坡（那会退化成硬切）
    assert!(super::ms_to_frames(0.0, 44_100) >= 1);
}

/// 设备块比淡化区更长时，淡化必须**在块内**单调走完，而不是一次跳变。
#[test]
fn snapshot_crossfade_is_monotonic_within_one_block() {
    let total = 8usize;
    let frames = 16usize;
    let mut cur = vec![1.0f32; frames * 2];
    let from = vec![0.0f32; frames * 2];
    super::blend_snapshot_windows_in_place(&mut cur, &from, total, total);
    for f in 0..total - 1 {
        assert!(
            cur[f * 2] <= cur[(f + 1) * 2] + 1e-6,
            "淡化区必须单调: f={f}"
        );
    }
    assert!(
        (cur[(total + 1) * 2] - 1.0).abs() < 1e-6,
        "淡化区之后保持新值"
    );
}

/// 5ms 试听斜坡：跨块总时长精确、逐帧单调、无阶跃。
#[test]
fn live_gain_ramp_reaches_target_in_five_ms_without_steps() {
    let mut clip = clip_with_dyn(None, None);
    clip.gain = 1.0;
    let snap = EngineSnapshot {
        sample_rate: 48_000,
        duration_frames: 0,
        track_ids: Arc::new(vec!["t".to_string()]),
        clips: Arc::new(vec![clip]),
        midi_preview: Arc::new(hifishifter_kernel::midi_preview::MidiPreviewSchedule::default()),
    };
    let mut ramp = LiveGainRampState::default();
    ramp.prepare(&snap);
    let frames = super::ms_to_frames(super::LIVE_GAIN_RAMP_MS, 48_000);
    let mut previous = 1.0f32;
    for _ in 0..frames {
        let gain = ramp.gain_at(0, 0.5, 48_000);
        assert!(gain <= previous + 1e-6, "斜坡必须单调下降");
        assert!((gain - previous).abs() <= 0.5 / frames as f32 + 1e-5);
        previous = gain;
    }
    assert!((previous - 0.5).abs() < 1e-6, "5ms 后必须精确到目标");
    assert_eq!(ramp.gain_at(0, 0.5, 48_000), 0.5, "稳态零额外斜坡");
}

/// App 实时路径的分配门禁。
///
/// `render_callback_f32`（实时音频回调）每帧走到
/// `mix_snapshot_clips_into_scratch`，而淡化收口后这里多了一次跨 crate 的
/// `ClipFade::gain_at` 调用。插件侧的 RT 路径有 `test_allocator` 兜底，App 侧
/// 此前一条断言都没有（`measure_peak_alloc` 长期是死代码）。这里用真实的
/// 淡入/淡出 LUT 走一遍，把"实时混音零分配"钉住。
///
/// 【必须串行】`measure_peak_alloc` 的计数器是进程级的；CI 与本地的工作区
/// 测试都以 `--test-threads=1` 运行（见 `.github/workflows/build.yml`）。
#[test]
fn mixing_a_faded_clip_on_the_audio_thread_does_not_allocate() {
    let mut clip = clip_with_dyn(None, None);
    clip.length_frames = 64;
    clip.src = ResampledStereo {
        sample_rate: 44_100,
        frames: 64,
        pcm: Arc::new(vec![0.5f32; 64 * 2]),
    };
    clip.src_end_frame = 64;
    clip.fade_in_frames = 16;
    clip.fade_out_frames = 16;
    clip.fade_in_lut = Some(hifishifter_kernel::fade_curves::global_fade_lut(
        0.0, 0.0, false,
    ));
    clip.fade_out_lut = Some(hifishifter_kernel::fade_curves::global_fade_lut(
        0.0, 0.0, true,
    ));
    let snap = EngineSnapshot {
        sample_rate: 44_100,
        duration_frames: 64,
        track_ids: Arc::new(vec!["track-a".to_string()]),
        clips: Arc::new(vec![clip]),
        midi_preview: Arc::new(hifishifter_kernel::midi_preview::MidiPreviewSchedule::default()),
    };

    let mut scratch = vec![0.0f32; 64 * 2];
    // 预热一次：排除首次触碰（惰性初始化等）的一次性分配。
    super::mix_snapshot_clips_into_scratch(64, &snap, 0, 64, &mut scratch, None);

    let (_, peak) = crate::alloc_probe::measure_peak_alloc(|| {
        super::mix_snapshot_clips_into_scratch(64, &snap, 0, 64, &mut scratch, None);
    });
    assert_eq!(peak, 0, "App 实时混音路径分配了 {peak} 字节");

    // 顺带确认这条路径真的产出了非静音（否则"零分配"可能只是空跑）。
    assert!(scratch.iter().any(|v| v.abs() > 1e-6), "混音结果不应全静音");
}
