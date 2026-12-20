/*
 * formant_morph/mod.rs - Clip 级共振峰迁移（LPC 极点迁移 + STFT 频域比值滤波）。
 *
 * 主要内容：
 * - apply_formant_morph_mono / apply_formant_morph_interleaved：稳定公开 API
 *   （签名与 2026-04-30 设计 spec 保持兼容，调用方零改动）。
 * - vowel_formant_preset：元音预设查表（纯工具，当前未接线，不参与本模块算法）。
 * - 共享常量表（分析速率 / LPC 阶数 / 候选区间 / 限幅等，调参入口集中在此）。
 *
 * 与其他模块的关系：
 * - 由 formant_cache.rs 在重建 clip 缓存时调用。
 * - 由 audio_engine/snapshot.rs / commands/playback.rs 间接消费缓存结果。
 * - audio/mixdown.rs（导出）同样经 formant_cache 间接消费。
 * - 子模块分工：
 *   - decimator.rs  抗混叠降采样到分析域
 *   - lpc.rs        自相关 / Levinson-Durbin / Durand-Kerner 求根 / 极点换算
 *   - track.rs      共振峰候选筛选与轨迹平滑
 *   - correction.rs 目标极点 / 频域比值 H(k) / 浊音 gate / 能量对齐 / 软限幅
 *   - analysis.rs   供 IPC 的源共振峰统计（与 DSP 共用同一套分析代码）
 *
 * 算法要点（2026-08-31 重写，替代旧 STFT 倒谱包络扭曲路线）：
 * 1. 分析域降采样到 ~11 kHz + 低阶 LPC(order 12)：让极点是真共振峰而非谐波
 *    （旧路线 R1：倒谱 lifter 分辨率 200-400 Hz，校正滤波器无峰/谷结构 → 搬不动）。
 * 2. 候选筛选（频率/带宽/间距/显著性）失败则该帧恒等直通，
 *    不再使用区间中点常量兜底（旧路线 R2：假锚点导致映射几乎不动）。
 * 3. F1/F2 轨迹中值 + 限速 + 插值：消除逐帧抖动（旧路线 R3）。
 * 4. STFT 域施加 H(k) = |A_orig/A_target| 幅频比值，完全保留原相位，
 *    不做帧内 IIR 重合成（规避 2026-04-30 LPC 路线的截断与不稳定）。
 * 5. 逐帧 RMS 对齐 + 软限幅，替代末端硬 clamp。
 *
 * 维护说明：
 * - 公开 API 的"等长输出"契约必须保持：失败/不适用时返回原始 PCM 拷贝。
 * - 任何新的保护逻辑不得引入逐帧乱跳的增益（必须有时间平滑）。
 */

pub mod analysis;
mod correction;
mod decimator;
mod lpc;
mod track;

use crate::state::ClipFormantMorph;
use correction::VoicingGate;
use decimator::Decimator;
use lpc::FramePoles;

// ── 共享常量 ─────────────────────────────────────────────────────────────

/// 低于该采样率直接 bypass：低于 8kHz 的素材本身就没有可靠的 F2 信息。
const MIN_SAMPLE_RATE: u32 = 8_000;
/// 输入样本不足直接 bypass：连一个分析帧都做不满。
const MIN_INPUT_SAMPLES: usize = 512;
/// strength 低于此阈值视为关闭（避免极小浮点误差触发处理）。
const STRENGTH_EPS: f32 = 1.0e-5;
/// 输出整体峰值上限相对输入峰值的最大放大倍数。
const OUTPUT_PEAK_RATIO_LIMIT: f32 = 1.6;

/// 共振峰分析目标采样率（实际为 in_rate/D，见 decimator.rs）。
const ANALYSIS_TARGET_RATE: f32 = 11_025.0;
/// LPC 阶数：~11 kHz 下 5 kHz 内约 2 极点/共振峰 + 2（Praat 同款配方）。
const LPC_ORDER: usize = 12;
/// 分析帧长（秒）。
const ANALYSIS_FRAME_SEC: f32 = 0.025;
/// 分析帧步进（秒）。
const ANALYSIS_HOP_SEC: f32 = 0.010;

/// 目标 F1/F2 允许范围：与前端 VowelChart 坐标域严格一致
/// （此前前后端范围不一致，图上可点的位置后端够不着）。
const TARGET_F1_MIN: f64 = 250.0;
const TARGET_F1_MAX: f64 = 1_000.0;
const TARGET_F2_MIN: f64 = 540.0;
const TARGET_F2_MAX: f64 = 2_600.0;
/// 目标 F2 − F1 最小间距。
const TARGET_MIN_GAP: f64 = 200.0;

// ── 公开入口 ────────────────────────────────────────────────────────────

/// 单声道 PCM 共振峰迁移（公开 API，签名与重写前保持一致）。
///
/// 流程：
/// 1. 入口校验（disabled / 空输入 / 低采样率 / 短样本 / strength 接近 0）
///    → 直接 bypass；目标参数 clamp 到与前端一致的范围。
/// 2. 分析域：抗混叠降采样 → 逐帧 LPC（order 12）→ 求根 → 极点 →
///    候选筛选（失败帧不参与）→ 轨迹提取 + 中值/限速平滑。
///    整段无任何合格候选 → 严格直通（不经过 STFT 往返）。
/// 3. STFT 域（2048/1024，hop = N/4）：每个 hop 取最近分析帧的
///    A_orig 系数与极点，把 F1/F2 极点按平滑轨迹 + strength 迁移后重建
///    A_target，施加幅频比值 H = |A_orig/A_target|（相位完全保留），
///    增益指数为时间平滑的浊音 gate；随后逐帧 RMS 对齐。
/// 4. iSTFT / OLA（window² 归一化）→ 全局峰值保护 + 软限幅。
///
/// 参数说明：
/// - `input`：mono PCM。
/// - `sample_rate`：采样率（Hz）。
/// - `params`：用户指定的目标 F1 / F2 / strength。
///
/// 返回：长度与 input 一致的处理后 PCM。失败 / 不适用情况下返回原始 PCM 拷贝
/// （保持调用方"总能拿到等长输出"的契约）。
pub fn apply_formant_morph_mono(
    input: &[f32],
    sample_rate: u32,
    params: &ClipFormantMorph,
) -> Result<Vec<f32>, String> {
    if !params.enabled || input.is_empty() {
        return Ok(input.to_vec());
    }
    if sample_rate < MIN_SAMPLE_RATE || input.len() < MIN_INPUT_SAMPLES {
        return Ok(input.to_vec());
    }

    let strength = (params.strength as f32).clamp(0.0, 1.0);
    if strength <= STRENGTH_EPS {
        return Ok(input.to_vec());
    }

    let target_f1 = params.target_f1_hz.clamp(TARGET_F1_MIN, TARGET_F1_MAX) as f32;
    // F2 的间隙约束必须基于**钳制后**的 F1：用原始值时，越界的 F1（如旧工程
    // 文件 / IPC 直传 2000Hz）会把 F2 拉到 [F2_MAX, +∞) 之外。
    let target_f2 = params
        .target_f2_hz
        .clamp(TARGET_F2_MIN, TARGET_F2_MAX)
        .max(target_f1 as f64 + TARGET_MIN_GAP) as f32;

    // ── 1. 分析域：降采样 + 逐帧 LPC / 极点 / 候选 ──────────────────────
    let Some(mut decimator) = Decimator::new(sample_rate, ANALYSIS_TARGET_RATE as u32) else {
        return Ok(input.to_vec());
    };
    let analysis_rate = decimator.analysis_rate();
    let analysis = decimator.process(input);
    let frame_len = (analysis_rate * ANALYSIS_FRAME_SEC).round() as usize;
    let hop_a = (analysis_rate * ANALYSIS_HOP_SEC).round() as usize;
    if frame_len < LPC_ORDER * 2 || analysis.len() < frame_len {
        return Ok(input.to_vec());
    }
    let n_frames = (analysis.len() - frame_len) / hop_a + 1;

    let mut candidates: Vec<Option<track::FormantCandidate>> = Vec::with_capacity(n_frames);
    let mut frame_coeffs: Vec<Vec<f32>> = Vec::with_capacity(n_frames);
    let mut frame_poles: Vec<FramePoles> = Vec::with_capacity(n_frames);
    for f in 0..n_frames {
        let start = f * hop_a;
        let frame = &analysis[start..start + frame_len];
        let parsed = lpc::analyze_frame(frame, analysis_rate, LPC_ORDER).and_then(|lpc_res| {
            lpc::poly_roots(&lpc::coeffs_to_monic(&lpc_res.coeffs))
                .map(|roots| (lpc_res, lpc::roots_to_poles(&roots, analysis_rate)))
        });
        match parsed {
            Some((lpc_res, poles)) => {
                let cand = track::select_f1_f2(
                    &poles,
                    &lpc_res.coeffs,
                    analysis_rate,
                    lpc_res.residual_ratio,
                );
                candidates.push(cand);
                frame_coeffs.push(lpc_res.coeffs);
                frame_poles.push(poles);
            }
            None => {
                candidates.push(None);
                frame_coeffs.push(Vec::new());
                frame_poles.push(FramePoles::default());
            }
        }
    }

    // 整段没有任何合格共振峰候选 → 无元音素材，严格直通。
    if candidates.iter().all(|c| c.is_none()) {
        return Ok(input.to_vec());
    }

    let mut tracks = track::extract_tracks(&candidates);
    track::smooth_tracks(&mut tracks);

    // ── 2. STFT 域校正 ─────────────────────────────────────────────────
    let fft_size = if sample_rate >= 24_000 { 2_048 } else { 1_024 };
    let hop = fft_size / 4;
    let half = fft_size / 2 + 1;
    let hop_sec = hop as f32 / sample_rate as f32;
    let analysis_dur_sec = analysis.len() as f32 / analysis_rate;

    let analysis_window = hann_window(fft_size);
    let synthesis_window = analysis_window.clone();

    let mut planner = rustfft::FftPlanner::<f32>::new();
    let fft_forward = planner.plan_fft_forward(fft_size);
    let fft_inverse = planner.plan_fft_inverse(fft_size);
    let inv_n = 1.0 / fft_size as f32;

    let pad_left = fft_size - hop;
    let pad_right = fft_size;
    let mut padded = vec![0.0_f32; pad_left + input.len() + pad_right];
    padded[pad_left..pad_left + input.len()].copy_from_slice(input);

    let mut ola = vec![0.0_f32; padded.len()];
    let mut win_sum = vec![0.0_f32; padded.len()];
    let mut frame_buf: Vec<num_complex::Complex32> =
        vec![num_complex::Complex32::new(0.0, 0.0); fft_size];
    let mut gate = VoicingGate::new();
    let tracks_max = (tracks.len() - 1) as f32;
    let mut dry_windowed = vec![0.0_f32; fft_size];
    let mut wet_windowed = vec![0.0_f32; fft_size];

    let mut start = 0usize;
    while start + fft_size <= padded.len() {
        // 取帧 + 加窗
        let mut frame_energy = 0.0_f32;
        for i in 0..fft_size {
            let s = padded[start + i] * analysis_window[i];
            frame_buf[i] = num_complex::Complex32::new(s, 0.0);
            frame_energy += s * s;
        }

        // 极低能量帧：直接 OLA 原帧（保持原信号）
        if frame_energy < 1.0e-10 {
            for i in 0..fft_size {
                ola[start + i] += frame_buf[i].re * synthesis_window[i];
                win_sum[start + i] += synthesis_window[i] * synthesis_window[i];
            }
            start += hop;
            continue;
        }

        // 帧中心时间 → 分析帧索引。
        // 注意单位：`start`/`pad_left` 是**输出采样**域（`sample_rate`），
        // 必须先除以 `sample_rate` 换成秒，再与 `analysis_dur_sec`（秒）比较；
        // 若先 clamp 再除，采样数会被秒数量级直接截断，导致 `af` 恒为 0
        // （共振峰滤波器冻结在首帧）。
        let t_sec = (((start + fft_size / 2) as f32 - pad_left as f32).max(0.0)
            / sample_rate as f32)
            .min(analysis_dur_sec);
        let af_f = (t_sec / ANALYSIS_HOP_SEC).clamp(0.0, tracks_max);
        // 不变式：candidates / frame_coeffs / frame_poles 严格同步 push，非空一起非空。
        // 上方 "af 恒为 0" 的历史修复就在这个易漂移区（见本函数注释），显式钉住
        // **三者等长**；release 下的防护不依赖 debug_assert，见下面的 `.get()`。
        debug_assert!(
            !frame_coeffs.is_empty()
                && frame_coeffs.len() == candidates.len()
                && frame_poles.len() == candidates.len(),
            "frame_coeffs/frame_poles must track candidates and stay equal in length"
        );
        let af = (af_f.round() as usize).min(frame_coeffs.len().saturating_sub(1));

        let gate_val = gate.advance(
            track::interpolate_at(&tracks, af_f)
                .map(|t| t.voiced)
                .unwrap_or(0.0),
            hop_sec,
        );

        // 【为什么用 .get 而不是 [af]】不变式一旦漂移，release 构建里的索引会
        // panic（本函数跑在渲染线程）。取不到就落回"原样 OLA"分支，与 gate 关闭
        // 同一条退化路径 —— 行为收敛，绝不崩。
        let frame_data = candidates
            .get(af)
            .and_then(|cand| cand.as_ref())
            .zip(frame_coeffs.get(af))
            .zip(frame_poles.get(af))
            .map(|((cand, coeffs), poles)| (cand, coeffs, poles))
            .filter(|(_, coeffs, _)| !coeffs.is_empty() && gate_val > STRENGTH_EPS);

        if let Some((cand, coeffs, poles)) = frame_data {
            fft_forward.process(&mut frame_buf);

            // 目标极点：仅迁移 F1/F2（按平滑轨迹插值 + strength），其余极点不动
            let mut moved_pairs = poles.pairs.clone();
            for p in moved_pairs.iter_mut() {
                if (p.freq_hz - cand.f1.freq_hz).abs() < 1.0 {
                    p.freq_hz =
                        correction::moved_pole_freq(tp_f1(&tracks, af_f), target_f1, strength);
                } else if (p.freq_hz - cand.f2.freq_hz).abs() < 1.0 {
                    p.freq_hz =
                        correction::moved_pole_freq(tp_f2(&tracks, af_f), target_f2, strength);
                }
            }
            let coeffs_target = monic_to_analysis(&lpc::poles_to_coeffs(
                &moved_pairs,
                &poles.real_roots,
                analysis_rate,
            ));

            // H(k) = |A_orig / A_target|（限幅 + 模型奈奎斯特外衰减）
            let h_db = correction::h_ratio_db(
                coeffs,
                &coeffs_target,
                fft_size,
                sample_rate as f32,
                analysis_rate,
            );

            // Y = X · 10^(H·gate/20)，共轭对称
            for k in 0..half {
                let scale = 10.0_f32.powf(h_db[k] * gate_val / 20.0);
                frame_buf[k] *= scale;
            }
            for k in 1..half - 1 {
                frame_buf[fft_size - k] = frame_buf[k].conj();
            }

            fft_inverse.process(&mut frame_buf);

            // 加合成窗 + 逐帧 RMS 对齐（缓冲区在循环外分配，避免每 hop 两次堆分配）
            for (i, (s, w)) in padded[start..start + fft_size]
                .iter()
                .zip(analysis_window.iter())
                .enumerate()
            {
                dry_windowed[i] = s * w;
            }
            for (i, c) in frame_buf.iter().enumerate() {
                wet_windowed[i] = c.re * inv_n;
            }
            correction::match_frame_energy(&dry_windowed, &mut wet_windowed);
            for i in 0..fft_size {
                ola[start + i] += wet_windowed[i] * synthesis_window[i];
                win_sum[start + i] += synthesis_window[i] * synthesis_window[i];
            }
        } else {
            // 非浊音 / gate 关闭：原样 OLA
            for i in 0..fft_size {
                ola[start + i] += frame_buf[i].re * synthesis_window[i];
                win_sum[start + i] += synthesis_window[i] * synthesis_window[i];
            }
        }

        start += hop;
    }

    // ── 3. 归一化 + 截断 + 保护 ────────────────────────────────────────
    for (s, w) in ola.iter_mut().zip(win_sum.iter()) {
        if *w > 1.0e-8 {
            *s /= *w;
        }
    }
    let mut out = vec![0.0_f32; input.len()];
    out.copy_from_slice(&ola[pad_left..pad_left + input.len()]);
    correction::soft_limit(&mut out, input);
    Ok(out)
}

/// 取平滑轨迹上 af_f 处的 F1（失败回退 0，调用方以 candidates 判空保护）。
fn tp_f1(tracks: &[track::TrackPoint], af_f: f32) -> f32 {
    track::interpolate_at(tracks, af_f)
        .map(|t| t.f1_hz)
        .unwrap_or(0.0)
}

/// 取平滑轨迹上 af_f 处的 F2。
fn tp_f2(tracks: &[track::TrackPoint], af_f: f32) -> f32 {
    track::interpolate_at(tracks, af_f)
        .map(|t| t.f2_hz)
        .unwrap_or(0.0)
}

/// z 的升幂首一多项式 → 分析约定系数 a[1..=p]。
///
/// A(z⁻¹) = z⁻ⁿ·P(z) ⇒ a_k = c_{n−k}（P 的升幂系数去掉最高次后取反序）。
fn monic_to_analysis(monic: &[f32]) -> Vec<f32> {
    if monic.len() < 2 {
        return Vec::new();
    }
    monic[..monic.len() - 1].iter().rev().copied().collect()
}

/// Hann 窗。
fn hann_window(len: usize) -> Vec<f32> {
    if len <= 1 {
        return vec![1.0; len];
    }
    let denom = (len - 1) as f32;
    (0..len)
        .map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / denom).cos())
        .collect()
}

/// 多声道 PCM 共振峰迁移（公开 API，签名与重写前保持一致）。
///
/// 行为约定：
/// - channels == 0 → 错误。
/// - channels == 1 → 直接走 mono 路径。
/// - channels >= 2 → 取通道平均得到 mono 分析信号、跑 mono 算法、然后把
///   `wet - dry` delta 加回每个原通道（保留通道间相对差与立体声成像）。
pub fn apply_formant_morph_interleaved(
    input: &[f32],
    sample_rate: u32,
    channels: usize,
    params: &ClipFormantMorph,
) -> Result<Vec<f32>, String> {
    if channels == 0 {
        return Err("channels == 0".to_string());
    }
    if channels == 1 {
        return apply_formant_morph_mono(input, sample_rate, params);
    }
    if input.is_empty() || !params.enabled {
        return Ok(input.to_vec());
    }
    let frames = input.len() / channels;
    if frames == 0 {
        return Ok(input.to_vec());
    }

    let mono = average_channels_to_mono(input, channels, frames);
    let processed_mono = apply_formant_morph_mono(&mono, sample_rate, params)?;

    Ok(apply_mono_delta_to_interleaved(
        input,
        channels,
        &mono,
        &processed_mono,
    ))
}

/// 元音 → 目标共振峰预设（F1, F2，单位 Hz）。
///
/// 当前**无任何调用方**（前端经 IPC 用的是显式 `target_f1_hz / target_f2_hz`）。
/// 保留为纯查表工具，供将来接线；本模块算法不依赖它。
pub fn vowel_formant_preset(vowel: &str) -> Option<(f64, f64)> {
    match vowel.trim().to_ascii_lowercase().as_str() {
        "a" | "aa" | "ah" | "啊" | "あ" | "ア" => Some((800.0, 1_200.0)),
        "e" | "eh" | "诶" | "欸" | "え" | "エ" => Some((500.0, 1_900.0)),
        "i" | "ee" | "yi" | "衣" | "い" | "イ" => Some((300.0, 2_300.0)),
        "o" | "oh" | "哦" | "お" | "オ" => Some((500.0, 900.0)),
        "u" | "oo" | "wu" | "乌" | "う" | "ウ" => Some((350.0, 750.0)),
        _ => None,
    }
}

// ── 内部辅助 ────────────────────────────────────────────────────────────

fn average_channels_to_mono(input: &[f32], channels: usize, frames: usize) -> Vec<f32> {
    let mut mono = vec![0.0_f32; frames];
    let inv_ch = 1.0 / channels as f32;
    for frame_idx in 0..frames {
        let mut sum = 0.0_f32;
        for ch in 0..channels {
            sum += input[frame_idx * channels + ch];
        }
        mono[frame_idx] = sum * inv_ch;
    }
    mono
}

fn apply_mono_delta_to_interleaved(
    input: &[f32],
    channels: usize,
    dry_mono: &[f32],
    wet_mono: &[f32],
) -> Vec<f32> {
    let frames = dry_mono.len().min(wet_mono.len());
    let mut out = input.to_vec();
    for frame_idx in 0..frames {
        let delta = wet_mono[frame_idx] - dry_mono[frame_idx];
        for ch in 0..channels {
            let idx = frame_idx * channels + ch;
            let v = input[idx] + delta;
            out[idx] = if !v.is_finite() {
                0.0
            } else {
                v.clamp(-0.99, 0.99)
            };
        }
    }
    out
}

// ─────────────────────────────────────────────────────────────────────────
// 测试
// ─────────────────────────────────────────────────────────────────────────
#[cfg(test)]
mod tests;
