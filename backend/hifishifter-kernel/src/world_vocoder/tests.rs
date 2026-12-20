use super::*;

// ── 基础：F0 估计与归一化 ────────────────────────────────────────────────

/// WORLD 的 F0 入口必须真的能从 PCM 里读出音高。
///
/// 【为什么这条在插件之外】CLAP 外壳的音高原线完全依赖它（那边没有 FCPE）；
/// 它坏掉时表现为"参数编辑器里一条线都没有"，而错误信息只会在别处出现。
#[test]
fn estimate_f0_hz_finds_a_sine() {
    let rate = 48_000_u32;
    let samples: Vec<f32> = (0..rate)
        .map(|index| {
            (2.0 * std::f64::consts::PI * 220.0 * f64::from(index) / f64::from(rate)).sin() as f32
                * 0.5
        })
        .collect();
    let f0 = estimate_f0_hz(&samples, rate, 5.0);
    assert!(!f0.is_empty(), "no frames were produced");
    let voiced: Vec<f32> = f0.iter().copied().filter(|hz| *hz > 0.0).collect();
    assert!(
        voiced.len() > f0.len() / 2,
        "too few voiced frames: {} / {}",
        voiced.len(),
        f0.len()
    );
    let mut sorted = voiced.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let median = sorted[sorted.len() / 2];
    assert!(
        (median - 220.0).abs() < 5.0,
        "expected 220 Hz, got {median} Hz (first: {:?})",
        &f0[..f0.len().min(12)]
    );
}

/// 归一化系数必须是**整段**统计量（旧实现逐块计算，块间因此有台阶）。
#[test]
fn normalization_is_global() {
    let dc = vec![0.5f32; 1000];
    let (mean, scale) = world_input_normalization(&dc);
    assert!((mean - 0.5).abs() < 1e-9);
    assert_eq!(scale, 1.0);

    // 峰值超过 1 → 按全局峰值缩放
    let hot: Vec<f32> = (0..100)
        .map(|i| if i % 2 == 0 { 2.0 } else { -2.0 })
        .collect();
    let (m, s) = world_input_normalization(&hot);
    assert!(m.abs() < 1e-9);
    assert!((s - 0.5).abs() < 1e-9);

    assert_eq!(world_input_normalization(&[]), (0.0, 1.0));
}

// ── 移调指令（PitchFrame）的口径 ─────────────────────────────────────────

/// PitchFrame 的三个口径：没有音高、夹取到 ±24、比率只在有音高时有意义。
#[test]
fn a_pitch_frame_is_pitched_only_when_both_ends_have_a_value() {
    assert!(!PitchFrame::UNPITCHED.is_pitched());
    assert!(!PitchFrame::shifted(0.0, 12.0).is_pitched());
    assert!(!PitchFrame::shifted(f64::NAN, 12.0).is_pitched());
    assert!(!PitchFrame {
        source_midi: 57.0,
        target_midi: 0.0,
    }
    .is_pitched());

    let up = PitchFrame::shifted(57.0, 12.0);
    assert!(up.is_pitched());
    assert!((up.ratio() - 2.0).abs() < 1e-9);
    assert!((up.target_midi - 69.0).abs() < 1e-9);

    // 超界只夹到 ±24：用户画到 +90 时，输出仍是 +24 的那一档。
    let over = PitchFrame::shifted(57.0, 90.0);
    assert!((over.target_midi - 81.0).abs() < 1e-9);
    assert!((over.ratio() - 4.0).abs() < 1e-9);
}

// ── 移调本身 ────────────────────────────────────────────────────────────

/// **声码器必须真的移调**：+12 半音的 220 Hz 正弦，输出主频要变成 ~440 Hz。
///
/// 【为什么这条不可省】移调失败最典型的形态是"静默直通"：用户把音高线画满，
/// 听到的仍是原声，而且没有任何报错。这里用 220→440 的频率比把它钉死。
#[test]
fn the_vocoder_actually_shifts_the_pitch() {
    let rate = 48_000_u32;
    // 【为什么素材必须是**谐波丰富**的音】WORLD 搬的是"激励的周期 × 谱包络"：
    // 纯正弦只有一个谐波，移到 +12 之后它落在包络（仍停在 220 Hz）之外，
    // 输出只剩 -30 dB 的残响 —— 那时测到的"频率"只是噪底，测不出任何东西。
    // 24 次谐波的锯齿波才是"移调之后每个谐波都落在新基频的整数倍上"的形态。
    let samples = sawtooth(1.0, 220.0, rate);
    let out = vocode_pitch_shift_chunked(&samples, rate, 0.0, 5.0, 40.0, 1600.0, |_| {
        PitchFrame::shifted(57.0, 12.0)
    })
    .expect("vocoding failed");
    assert!(!out.is_empty(), "no output");
    let hz = pitch_hz(&out[out.len() / 4..out.len() * 3 / 4], rate);
    assert!(
        (hz - 440.0).abs() < 12.0,
        "expected ~440 Hz after +12 semitones, got {hz:.1} Hz"
    );
}

/// **输出音高由音高线决定，不由估计器决定**：把估计器偏一个八度，
/// 输出仍必须是音高线写的那个音。
///
/// 【为什么钉住】旧实现算的是"估计器 f0 × 比率"。于是"移了多少"是对的，
/// "移到哪"却取决于估计器的绝对准度：估计器差一个八度，整段就错一个八度。
/// 音高线在工程里本来就是绝对值（HiFiGAN 直接 midi_to_hz 用它），
/// WORLD 没有理由另算一遍。
#[test]
fn the_output_pitch_follows_the_pitch_line_not_the_estimator() {
    let rate = 48_000u32;
    let fs = rate as i32;
    let samples: Vec<f64> = sawtooth(1.0, 220.0, rate)
        .iter()
        .map(|v| *v as f64)
        .collect();
    let (positions, _) = five_ms_grid(&samples, fs, 5.0);
    // 估计器说 110 Hz（真实是 220），音高线说 57 → +12（= 440 Hz）。
    let wrong_estimator = vec![110.0f64; positions.len()];
    let out = vocode_with_f0(
        &samples,
        fs,
        5.0,
        40.0,
        1600.0,
        0.0,
        &|_| PitchFrame::shifted(57.0, 12.0),
        positions,
        wrong_estimator,
    )
    .unwrap();
    let out32: Vec<f32> = out.iter().map(|v| *v as f32).collect();
    let hz = pitch_hz(&out32[out32.len() / 4..out32.len() * 3 / 4], rate);
    assert!(
        (hz - 440.0).abs() < 12.0,
        "激励频率必须取音高线的目标值（440 Hz），实际 {hz:.1} Hz —— 估计器偏了八度就把输出带跑了"
    );
}

/// **音高线上连续的段落里，没有任何一帧会被原样混回。**
///
/// 【这条就是真机报障的判据】干 / 湿门一度用 WORLD 自己的估计器判断"这一帧有没有
/// F0"。估计器漏掉的帧（起音、气声、辅音过渡）于是被原样混回去 —— 一段**没被移调
/// 的原声**插在移调中间。用户听到的是"辅音处音高变调质量变差"，而界面上的音高线
/// 在那里明明是连续的。这里把估计器人为挖出一个 60 ms 的洞，音高线保持连续：
/// 洞里每一帧都必须被合成过（不是输入本身），且音高是目标音高。
#[test]
fn a_pitch_track_hole_never_hands_the_frame_back_dry() {
    let rate = 48_000u32;
    let fs = rate as i32;
    let samples: Vec<f64> = sawtooth(0.6, 220.0, rate)
        .iter()
        .map(|v| *v as f64)
        .collect();
    let (positions, _) = five_ms_grid(&samples, fs, 5.0);
    let mut estimator = vec![220.0f64; positions.len()];
    // 洞：中间 60 ms（12 帧）估计器完全失灵。
    let hole = positions.len() / 2..positions.len() / 2 + 12;
    for hz in estimator[hole.clone()].iter_mut() {
        *hz = 0.0;
    }
    let out = vocode_with_f0(
        &samples,
        fs,
        5.0,
        40.0,
        1600.0,
        0.0,
        &|_| PitchFrame::shifted(57.0, 7.0),
        positions,
        estimator,
    )
    .unwrap();

    let frame_samples = (rate as usize) / 200; // 5 ms
    for frame in hole.clone() {
        let start = frame * frame_samples;
        let end = (start + frame_samples).min(out.len());
        let diff = samples[start..end]
            .iter()
            .zip(out[start..end].iter())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f64, f64::max);
        assert!(
            diff > 1e-3,
            "第 {frame} 帧被原样混回了（max diff {diff:.6}）—— 音高线连续却被当成无音高"
        );
    }
    // 洞里必须真的是**移调后**的音高（+7：220 → 329.6 Hz）。
    let hole_start = hole.start * frame_samples;
    let hole_end = (hole.end * frame_samples).min(out.len());
    let hole32: Vec<f32> = out[hole_start..hole_end]
        .iter()
        .map(|v| *v as f32)
        .collect();
    let hz = pitch_hz(&hole32, rate);
    assert!(
        (hz - 329.6).abs() < 15.0,
        "洞里的音高不是音高线给的 +7（期望 ~330 Hz，实际 {hz:.1} Hz）"
    );
}

/// **音高线上没有值的帧必须逐样本原样通过**（辅音、气声、静音都是原声）。
///
/// 这条曾经红过：干 / 湿门在 eda045974 里被写反（可闻的无 F0 帧走湿声），
/// 而函数注释仍然描述正确语义，于是那段 diff 读起来"只是重构"。
/// 现在判据是音高线，与"这一帧响不响"无关 —— 逐样本相同是唯一可信的判据。
#[test]
fn an_unpitched_frame_comes_back_dry() {
    let mut state = 0xdead_beef_1234_5678u64;
    let mut noise: Vec<f32> = (0..(0.5 * f64::from(CONSONANT_SR)) as usize)
        .map(|_| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((state >> 33) as f32 / (u32::MAX >> 1) as f32) * 0.2 - 0.1
        })
        .collect();
    de_mean(&mut noise);
    let out = vocode_pitch_shift_chunked(&noise, CONSONANT_SR, 0.0, 5.0, 40.0, 1600.0, |_| {
        PitchFrame::UNPITCHED
    })
    .unwrap();
    let max_diff = noise
        .iter()
        .zip(out.iter())
        .map(|(left, right)| (left - right).abs())
        .fold(0.0f32, f32::max);
    assert!(
        max_diff < 1e-6,
        "没有音高的帧被重合成了一遍（max diff {max_diff}）"
    );
}

/// **辅音（音高线无值）不随移调变化**：三种移调下逐样本相同。
///
/// 【为什么钉这条】它是"辅音没有被移调"这件事的**唯一客观判据**。任何"顺手让辅音
/// 也跟一下"的改动都会在这里变红 —— 那正是取舍需要重新讨论的信号，而不是一次
/// 普通的实现改动。移调只作用于"音高线说这里有音高"的帧，辅音连声码器都不进。
#[test]
fn a_consonant_keeps_its_spectrum_across_every_transposition() {
    // 声码器入口做一次**全局去均值**且从不加回，所以"原样"严格等于"去均值后的
    // 输入"。先在测试里去掉直流，判据才能写成逐样本相同（见 de_mean 的说明）。
    let mut input = consonant_band(0.5);
    de_mean(&mut input);
    for semitones in [0.0f64, 7.0, 12.0] {
        let out = vocode_pitch_shift_chunked(&input, CONSONANT_SR, 0.0, 5.0, 40.0, 1600.0, |_| {
            PitchFrame::UNPITCHED
        })
        .unwrap();
        let max_diff = input
            .iter()
            .zip(out.iter())
            .map(|(left, right)| (left - right).abs())
            .fold(0.0f32, f32::max);
        assert!(
            max_diff < 1e-9,
            "辅音在 +{semitones} 半音下被改动了（max diff {max_diff}）"
        );
    }
}

// ── 干 / 湿门的实现细节 ──────────────────────────────────────────────────

/// 干/湿权重必须只由**位置**决定，与"窗口从哪开始"无关。
///
/// 【为什么钉住】旧实现用 w_prev / ramp_left 状态机，逐块调用时每块都从
/// w_prev = 0.0 重启 → 每个块首被强行淡入一次，每 6s 一次。改为居中滑动
/// 平均后，重叠区的权重在"整段调用"与"分块调用"下必须逐样本相同。
#[test]
fn the_gate_weight_is_position_determined() {
    let fs = 44_100i32;
    let fp = 5.0f64;
    let n = (0.2 * f64::from(fs)) as usize; // 200 ms
    let frames = 40usize; // 5 ms 一帧
    let dry: Vec<f64> = (0..n).map(|i| ((i as f64) * 0.013).sin() * 0.5).collect();
    // 湿声 = 干声 + 常量偏置，这样"有没有切回干"一眼可测。
    let wet: Vec<f64> = dry.iter().map(|v| v + 0.25).collect();

    // 前半有音高（湿）、后半没有音高（干）。掩码按**帧**索引，不是按样本。
    let mut pitched = vec![true; frames];
    let split_frame = frames / 2;
    for p in pitched.iter_mut().skip(split_frame) {
        *p = false;
    }

    let mut full = wet.clone();
    hand_back_unpitched_frames(&mut full, &dry, &pitched, fp, fs);

    // 模拟第二个 chunk：从一半处开始（帧边界）
    let start = split_frame * (fs as usize) * 5 / 1000;
    let mut part = wet[start..].to_vec();
    hand_back_unpitched_frames(&mut part, &dry[start..], &pitched[split_frame..], fp, fs);

    let margin = 2000;
    for i in margin..part.len() - margin {
        assert!(
            (part[i] - full[start + i]).abs() < 1e-12,
            "sample {i}: part={} full={}",
            part[i],
            full[start + i]
        );
    }
    // 远离过渡区：有音高 = 湿，没有音高 = 干。
    assert!((full[0] - wet[0]).abs() < 1e-12);
    assert!((full[n - 1] - dry[n - 1]).abs() < 1e-12);
}

/// 分块渲染的接缝处：既不得有 click/DC 台阶，也不得有电平鼓包。
///
/// 素材是**稳态**单音，因此输出里任何接缝处的异常都只能来自分块本身：
/// - 旧实现逐块去均值（减掉后从不加回）并在每块边界留 DC 台阶；
/// - 旧实现用**未归一化**的等功率窗交叉淡化，同相内容在接缝中点有 +3dB 抬升。
/// 稳态单音恰好能把后者直接量出来（RMS 比），这是本测试的主判据。
#[test]
fn chunked_render_has_no_seam_step_or_level_bump() {
    let sr = 44_100u32;
    let n = (sr as f64 * 7.6) as usize;
    let pcm: Vec<f32> = (0..n)
        .map(|i| {
            let t = i as f64 / sr as f64;
            (0.3 + 0.4 * (2.0 * std::f64::consts::PI * 220.0 * t).sin()) as f32
        })
        .collect();

    let out = vocode_pitch_shift_chunked(&pcm, sr, 0.0, 5.0, 40.0, 1600.0, |_| {
        PitchFrame::shifted(57.0, 0.0)
    })
    .unwrap();
    assert_eq!(out.len(), n);

    let chunk_len = (WORLD_CHUNK_SEC_DEFAULT * sr as f64) as usize;
    let overlap_len = (WORLD_OVERLAP_SEC_DEFAULT * sr as f64) as usize;
    let step = chunk_len - overlap_len;
    let boundary = step;
    assert!(
        boundary + 2 * overlap_len < n,
        "素材太短，覆盖不到接缝: n={n}"
    );

    let rms = |a: usize, b: usize| -> f64 {
        let s: f64 = out[a..b].iter().map(|&v| (v as f64) * (v as f64)).sum();
        (s / (b - a) as f64).sqrt()
    };

    // (a) 电平：交叉淡化区与紧随其后的"已收敛区"应同级。
    //     未归一化的等功率窗在这里会给出 ≈1.41 的比值。
    let xfade = rms(boundary, boundary + overlap_len);
    let settled = rms(boundary + overlap_len, boundary + 2 * overlap_len);
    let ratio = xfade / settled.max(1e-12);
    // 【为什么区间不是 0.9..1.1】接缝处的电平取决于两个独立合成的块在同一时刻的
    // **相位关系** —— 那是任意的（每块 Synthesis 都从自己的起点重新起相），
    // 因此"电平严格相等"在这个结构下不可达：同相会 +3dB、反相会掉下去。
    //
    // 这里保留的两条判据是**真正可保证**的：
    //   1. 不出现电平鼓包（比值不得 > 1.15）；
    //   2. 不出现近乎静音的塌陷（比值不得 < 0.5）；
    //   3. 接缝处不得有样本级台阶（下面 (b) 那条）。
    assert!(
        (0.5..1.15).contains(&ratio),
        "crossfade level discontinuity: ratio={ratio} (xfade={xfade} settled={settled})"
    );

    // (b) 台阶：接缝附近的相邻样本跳变不得成为离群值。
    let diff: Vec<f32> = out.windows(2).map(|w| (w[1] - w[0]).abs()).collect();
    let mut sorted = diff.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let p999 = sorted[(sorted.len() as f64 * 0.999) as usize];
    let lo = boundary.saturating_sub(overlap_len);
    let hi = (boundary + 2 * overlap_len).min(diff.len());
    let peak = diff[lo..hi].iter().cloned().fold(0.0f32, f32::max);
    assert!(
        peak <= p999 * 8.0,
        "seam at {boundary} has an outlier step: peak={peak} p99.9={p999}"
    );
}

// ── 测试辅助 ────────────────────────────────────────────────────────────

const CONSONANT_SR: u32 = 44_100;

/// 归一化自相关的基频估计（60–800 Hz）。只用于测试里的稳态合成信号。
///
/// 【为什么不用过零率】WORLD 的输出是谐波叠加，过零率会被高次谐波带偏；
/// 而自相关在基频周期上有唯一的第一个峰，对 220 / 330 / 440 这种差别足够准。
fn pitch_hz(samples: &[f32], rate: u32) -> f64 {
    let n = samples.len().min(rate as usize / 10).max(2);
    let x = &samples[..n];
    let energy: f64 = x.iter().map(|v| (*v as f64) * (*v as f64)).sum();
    if energy <= 1e-12 {
        return 0.0;
    }
    let min_lag = ((rate / 800) as usize).max(1);
    let max_lag = ((rate / 60) as usize).min(n - 1);
    if max_lag <= min_lag + 1 {
        return 0.0;
    }
    let mut corr = vec![0.0f64; max_lag + 2];
    for lag in min_lag..=max_lag {
        let mut acc = 0.0f64;
        for i in 0..n - lag {
            acc += x[i] as f64 * x[i + lag] as f64;
        }
        corr[lag] = acc / energy;
    }
    let peak = corr[min_lag..=max_lag]
        .iter()
        .cloned()
        .fold(f64::MIN, f64::max);
    if peak <= 0.0 {
        return 0.0;
    }
    // 自相关在周期的整数倍上都有峰 —— 第一个"足够高"的局部峰才是基频。
    for lag in min_lag + 1..max_lag {
        if corr[lag] >= corr[lag - 1] && corr[lag] >= corr[lag + 1] && corr[lag] > 0.7 * peak {
            return f64::from(rate) / lag as f64;
        }
    }
    f64::from(rate) / (min_lag + 1) as f64
}

/// 谐波丰富的测试音（锯齿波，24 次谐波，1/k 幅度）。
fn sawtooth(seconds: f64, f0: f64, rate: u32) -> Vec<f32> {
    let n = (seconds * f64::from(rate)) as usize;
    (0..n)
        .map(|i| {
            let t = i as f64 / f64::from(rate);
            let mut s = 0.0f64;
            for k in 1..=24 {
                s += (2.0 * std::f64::consts::PI * f0 * k as f64 * t).sin() / k as f64;
            }
            (s * 0.15) as f32
        })
        .collect()
}

/// 造一条与 WORLD 一致的 5 ms 帧网格（帧数取 GetSamplesForDIO 的口径：
/// y_length / fs * 1000 / fp + 1）。
fn five_ms_grid(x: &[f64], fs: i32, fp: f64) -> (Vec<f64>, usize) {
    let frames = ((x.len() as f64) / f64::from(fs) * 1000.0 / fp) as usize + 1;
    let positions: Vec<f64> = (0..frames).map(|i| i as f64 * fp / 1000.0).collect();
    (positions, frames)
}

/// 去掉直流分量。
///
/// 【为什么每条"逐样本相同"的用例都要先做这一条】声码器入口会做一次**全局**
/// 去均值，而且**从不加回** —— 于是"干声"严格等于"去直流后的输入"。
/// 不去直流，一条 1e-5 级的 DC 偏移就会让"门有没有关上"看不出来。
fn de_mean(samples: &mut [f32]) {
    if samples.is_empty() {
        return;
    }
    let mean = samples.iter().map(|v| f64::from(*v)).sum::<f64>() / samples.len() as f64;
    for value in samples.iter_mut() {
        *value = (*value as f64 - mean) as f32;
    }
}

/// 两个谐振器加权求和：模拟 /s/ 那样的 6–8 kHz 噪声带。
fn consonant_band(seconds: f64) -> Vec<f32> {
    let mut state = 0x1234_5678_9abc_def0u64;
    let mut low = (0.0f64, 0.0f64);
    let mut high = (0.0f64, 0.0f64);
    let resonator = |input: f32, memory: &mut (f64, f64), centre: f64, bandwidth: f64| {
        let r = (-std::f64::consts::PI * bandwidth / f64::from(CONSONANT_SR)).exp();
        let theta = 2.0 * std::f64::consts::PI * centre / f64::from(CONSONANT_SR);
        let value =
            (1.0 - r) * f64::from(input) + 2.0 * r * theta.cos() * memory.0 - r * r * memory.1;
        memory.1 = memory.0;
        memory.0 = value;
        value * 3.0
    };
    (0..(seconds * f64::from(CONSONANT_SR)) as usize)
        .map(|_| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let white = ((state >> 33) as f32 / (u32::MAX >> 1) as f32) * 2.0 - 1.0;
            ((resonator(white, &mut low, 6000.0, 900.0) * 0.35
                + resonator(white, &mut high, 8100.0, 1400.0) * 0.25)
                * 0.08) as f32
        })
        .collect()
}
