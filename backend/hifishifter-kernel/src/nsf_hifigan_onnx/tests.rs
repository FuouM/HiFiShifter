use std::sync::Arc;

use super::smooth_tail_then_align;
use super::{
    formant_shifts_for_frames, mel_frame_count, quantize_key_shift, shift_n_fft,
    KEY_SHIFT_QUANTUM_SEMITONES,
};

/// 模型内容摘要：必须惰性缓存，且与"现读文件"的结果一致。
///
/// 【为什么钉住】该摘要进入整 clip 渲染键。若它不缓存，渲染键的计算就会
/// 在命令/快照路径上反复读整个权重文件；若它与文件内容脱钩，换模型后旧 PCM 会
/// 继续命中。
#[test]
fn model_digest_is_cached_and_matches_the_files() {
    let first = super::model_digest_cached();
    let second = super::model_digest_cached();
    assert_eq!(first, second, "digest must be cached, not recomputed");

    // 开发树里模型通常存在；若不存在则摘要为 None（合法降级）。
    if let Some(cached) = first {
        let (onnx, cfg) = super::resolve_model_paths().expect("digest implies paths resolve");
        let expected = super::digest_model_files(&onnx, &cfg)
            .expect("digest implies files are readable")
            .to_hex()
            .to_string();
        assert_eq!(cached, expected, "cached digest must match a fresh read");
    }
}

/// 只读能力轮询不能隐式启动模型线程；实际合成仍由TLS加载路径负责。
#[test]
fn availability_query_does_not_start_model_prewarm() {
    let started = super::PREWARM_STARTED.load(std::sync::atomic::Ordering::Acquire);
    let session_exists = super::SHARED_SESSION.get().is_some();
    for _ in 0..1000 {
        let _ = super::is_available();
    }
    assert_eq!(
        super::PREWARM_STARTED.load(std::sync::atomic::Ordering::Acquire),
        started
    );
    assert_eq!(super::SHARED_SESSION.get().is_some(), session_exists);
}

#[test]
fn model_cache_digest_changes_for_equal_length_middle_bytes_and_configuration() {
    let dir = std::env::temp_dir().join(format!("hfs-model-identity-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let model = dir.join("model.onnx");
    let config = dir.join("config.json");
    let mut bytes = vec![3_u8; 1024];
    std::fs::write(&model, &bytes).unwrap();
    std::fs::write(&config, b"config-a").unwrap();
    let before = super::digest_model_files(&model, &config).unwrap();
    bytes[512] = 4;
    std::fs::write(&model, &bytes).unwrap();
    let changed = super::digest_model_files(&model, &config).unwrap();
    assert_ne!(before, changed);
    std::fs::write(&config, b"config-b").unwrap();
    assert_ne!(changed, super::digest_model_files(&model, &config).unwrap());
    std::fs::remove_dir_all(&dir).unwrap();
}

/// 字面序列验证长素材批数、混合命中、最后不足整块的样本及cache写回契约。
#[test]
fn bounded_chunks_cover_all_samples_and_never_collect_an_unbounded_batch() {
    let calls = std::cell::RefCell::new(Vec::new());
    let saved = std::cell::RefCell::new(Vec::new());
    let out = super::assemble_bounded_chunks(
        19,
        2,
        3,
        0,
        2,
        |start, end| {
            if start == 6 {
                Some(Arc::new(vec![9.; (end - start) * 2]))
            } else {
                None
            }
        },
        |ranges| {
            calls.borrow_mut().push(ranges.to_vec());
            Ok(ranges
                .iter()
                .map(|&(start, end)| vec![start as f32; (end - start) * 2])
                .collect())
        },
        |start, end, wf| saved.borrow_mut().push((start, end, wf.len())),
    )
    .unwrap();
    assert_eq!(
        calls.into_inner(),
        vec![
            vec![(0, 3), (3, 6)],
            vec![(9, 12)],
            vec![(12, 15), (15, 18)],
            vec![(18, 19)]
        ]
    );
    assert_eq!(
        out,
        vec![
            0., 0., 0., 0., 0., 0., 3., 3., 3., 3., 3., 3., 9., 9., 9., 9., 9., 9., 9., 9., 9., 9.,
            9., 9., 12., 12., 12., 12., 12., 12., 15., 15., 15., 15., 15., 15., 18., 18.
        ]
    );
    assert_eq!(saved.borrow().last(), Some(&(18, 19, 2)));
}
#[test]
fn bounded_chunks_rebuild_corrupt_cache_and_do_not_store_invalid_model_output() {
    let writes = std::cell::Cell::new(0);
    let err = super::assemble_bounded_chunks(
        6,
        2,
        3,
        0,
        2,
        |_, _| Some(Arc::new(vec![f32::NAN; 6])),
        |_| Ok(vec![vec![0.; 6], vec![0.; 5]]),
        |_, _, _| writes.set(writes.get() + 1),
    )
    .unwrap_err();
    assert!(err.contains("invalid HiFiGAN chunk"));
    assert_eq!(writes.get(), 0);
    let out = super::assemble_bounded_chunks(
        1,
        2,
        3,
        0,
        2,
        |_, _| Some(Arc::new(vec![0.; 1])),
        |_| Ok(vec![vec![0.25, 0.5]]),
        |_, _, _| writes.set(writes.get() + 1),
    )
    .unwrap();
    assert_eq!(out, vec![0.25, 0.5]);
    assert_eq!(writes.get(), 1);
}
/// 重叠拼接在稳态输入下**不得**产生电平起伏。
///
/// 每块都返回同一个常数（模拟"相邻块内容一致"）。若窗口互补且按权重和
/// 归一，输出应逐样本等于该常数；任何**未归一化**的等功率窗都会在重叠区
/// 给出 `cos+sin ∈ [1, √2]` 的抬升 —— 那正是"每 6s 一次电平鼓包"。
#[test]
fn overlapping_chunks_reconstruct_a_constant_without_level_bump() {
    let (frames, hop, chunk, overlap) = (64usize, 4usize, 16usize, 8usize);
    let out = super::assemble_bounded_chunks(
        frames,
        hop,
        chunk,
        overlap,
        4,
        |_, _| None,
        |ranges| {
            Ok(ranges
                .iter()
                .map(|&(s, e)| vec![0.5f32; (e - s) * hop])
                .collect())
        },
        |_, _, _| {},
    )
    .unwrap();
    assert_eq!(out.len(), frames * hop);
    for (i, v) in out.iter().enumerate() {
        assert!(
            (v - 0.5).abs() < 1e-5,
            "sample {i} = {v}: the crossfade must not modulate a steady signal"
        );
    }
}

/// `overlap_frames == 0` 必须与旧的"直接覆盖拼接"**逐样本等价**。
///
/// 这是回退与 A/B 的前提：关掉重叠就回到修复前的行为。
#[test]
fn zero_overlap_matches_the_legacy_direct_splice() {
    let (frames, hop, chunk) = (19usize, 2usize, 3usize);
    let out = super::assemble_bounded_chunks(
        frames,
        hop,
        chunk,
        0,
        2,
        |_, _| None,
        |ranges| {
            Ok(ranges
                .iter()
                .map(|&(s, e)| vec![s as f32; (e - s) * hop])
                .collect())
        },
        |_, _, _| {},
    )
    .unwrap();
    let expected: Vec<f32> = vec![
        0., 0., 0., 0., 0., 0., 3., 3., 3., 3., 3., 3., 6., 6., 6., 6., 6., 6., 9., 9., 9., 9., 9.,
        9., 12., 12., 12., 12., 12., 12., 15., 15., 15., 15., 15., 15., 18., 18.,
    ];
    assert_eq!(out, expected);
}

/// 重叠超过块长时必须收敛到"纯交叉淡化"，不得死循环或留下空洞。
#[test]
fn oversized_overlap_terminates_and_covers_every_sample() {
    let (frames, hop, chunk) = (40usize, 2usize, 4usize);
    // overlap > chunk：内部必须钳到 chunk-1，否则 step 归零 → 死循环
    let out = super::assemble_bounded_chunks(
        frames,
        hop,
        chunk,
        999,
        4,
        |_, _| None,
        |ranges| {
            Ok(ranges
                .iter()
                .map(|&(s, e)| vec![1.0f32; (e - s) * hop])
                .collect())
        },
        |_, _, _| {},
    )
    .unwrap();
    assert_eq!(out.len(), frames * hop);
    for (i, v) in out.iter().enumerate() {
        assert!((v - 1.0).abs() < 1e-5, "sample {i} = {v}: coverage hole");
    }
}

/// 真模型超过旧30秒限制，尾块/48k秒域/暖命中/接缝均验证，不将HNSEP切块。
#[test]
#[ignore = "真实CPU HiFiGAN长素材诊断：显式运行，不自动重复"]
fn real_model_long_chunks_and_warm_cache_cover_the_complete_clip() {
    crate::vocoder_ort_session::set_runtime_ep_override(Some("cpu".into()));
    let rate = 48000u32;
    let seconds = 35;
    let samples = seconds * rate as usize;
    let input: Vec<f32> = (0..samples)
        .map(|i| {
            let phase = 2. * std::f64::consts::PI * 220. * i as f64 / rate as f64;
            (1..=12)
                .map(|k| 0.15 / k as f64 * (phase * k as f64).sin())
                .sum::<f64>() as f32
        })
        .collect();
    let cache = std::cell::RefCell::new(std::collections::BTreeMap::new());
    let writes = std::cell::RefCell::new(Vec::new());
    // 缓存值走 Arc（与生产 ChunkCacheEntry 同型）：命中路径只克隆引用计数。
    let get = |start: usize, end: usize, _: f64, _: f64| -> Option<std::sync::Arc<Vec<f32>>> {
        cache.borrow().get(&(start, end)).cloned()
    };
    let put = |start, end, c0, c1, wf: std::sync::Arc<Vec<f32>>| {
        writes.borrow_mut().push((start, end, c0, c1));
        cache.borrow_mut().insert((start, end), wf);
    };
    let began = std::time::Instant::now();
    let cold =
        super::infer_pitch_edit_chunked_optimized(&input, rate, 3., |_| 60., |_| 0., &get, &put)
            .unwrap();
    let cold_ms = began.elapsed().as_millis();
    let chunks = writes.borrow().clone();
    let began = std::time::Instant::now();
    let warm =
        super::infer_pitch_edit_chunked_optimized(&input, rate, 3., |_| 60., |_| 0., &get, &put)
            .unwrap();
    let warm_ms = began.elapsed().as_millis();
    assert_eq!(cold, warm);
    assert_eq!(writes.borrow().len(), chunks.len());
    assert_eq!(cold.len(), samples);
    assert!(cold.iter().all(|v| v.is_finite()));
    assert!(chunks.len() > super::CHUNK_BATCH_MAX);
    // 块按 `step = chunk - overlap` 推进（相邻块**重叠**，不再首尾相接）。
    let step = super::chunk_max_frames()
        - super::chunk_overlap_frames().min(super::chunk_max_frames() - 1);
    for (index, (start, end, c0, c1)) in chunks.iter().copied().enumerate() {
        assert!(end - start <= super::chunk_max_frames());
        if index > 0 {
            assert_eq!(start, chunks[index - 1].0 + step);
        }
        assert!((c0 - (3. + start as f64 * 512. / 44100.)).abs() < 1e-10);
        assert!((c1 - (3. + end as f64 * 512. / 44100.)).abs() < 1e-10);
    }
    assert!(chunks.last().unwrap().1 - chunks.last().unwrap().0 < super::chunk_max_frames());
    for second in 0..seconds {
        let lo = second * rate as usize;
        let rms = (cold[lo..lo + rate as usize]
            .iter()
            .map(|&v| (v as f64).powi(2))
            .sum::<f64>()
            / rate as f64)
            .sqrt();
        assert!(rms > 1e-4, "第{second}秒整段静音: {rms}");
    }
    let mut jumps = cold
        .windows(2)
        .map(|v| (v[1] - v[0]).abs())
        .collect::<Vec<_>>();
    jumps.sort_by(f32::total_cmp);
    let p99 = jumps[jumps.len() * 99 / 100];
    let mut boundary_max = 0_f32;
    // 接缝位于"下一块的起点"（= 上一块起点 + step），而非上一块的终点 ——
    // 加了重叠之后两者不再相等。
    for w in chunks.windows(2) {
        let at = ((w[1].2 - 3.) * rate as f64).round() as usize;
        if at > 0 && at < cold.len() {
            boundary_max = boundary_max.max((cold[at] - cold[at - 1]).abs());
        }
    }
    assert!(
        boundary_max < p99 * 8. + 1e-4,
        "异常接缝: max={boundary_max}, p99={p99}"
    );
    println!("HIFIGAN_LONG rate={rate} seconds={seconds} chunks={} batch_limit={} tail_frames={} cold_ms={cold_ms} warm_ms={warm_ms} warm_extra_runs=0 boundary_max={boundary_max:e} sample_jump_p99={p99:e}",
            chunks.len(),super::CHUNK_BATCH_MAX,chunks.last().unwrap().1-chunks.last().unwrap().0);
}

// ─── gender / 共振峰偏移（PitchAdjustableMelSpectrogram 移植）──────────────

/// 测试用配置：与 resources/models/nsf_hifigan/config.json 一致。
fn test_cfg() -> super::NsfHifiganConfig {
    super::NsfHifiganConfig {
        sampling_rate: 44_100,
        num_mels: 128,
        hop_size: 512,
        n_fft: 2048,
        win_size: 2048,
        fmin: 40.0,
        fmax: 16_000.0,
    }
}

fn test_basis(cfg: &super::NsfHifiganConfig) -> ndarray::Array2<f32> {
    super::mel_filterbank_slaney(
        cfg.sampling_rate,
        cfg.n_fft,
        cfg.num_mels,
        cfg.fmin,
        cfg.fmax,
    )
}

fn sine(n: usize, hz: f64, sr: f64) -> Vec<f32> {
    (0..n)
        .map(|i| (2.0 * std::f64::consts::PI * hz * i as f64 / sr).sin() as f32)
        .collect()
}

/// mel 频谱（[n_mels, frames] 行优先）在给定帧上能量最强的 bin 序号。
fn peak_bin(mel: &[f32], n_mels: usize, frame: usize) -> usize {
    let frames = mel.len() / n_mels;
    let mut best = 0usize;
    let mut best_v = f32::NEG_INFINITY;
    for m in 0..n_mels {
        let v = mel[m * frames + frame];
        if v > best_v {
            best_v = v;
            best = m;
        }
    }
    best
}

/// **核心行为**：正 keyShift 必须把频谱峰值搬到更高的 mel bin，负值搬到更低的。
///
/// 这是整个 gender 迁移的成败判据 —— `formant_shift_sign_is_positive_up` 只验证
/// 「cents → keyShift」的换算，本测试才验证「keyShift → 频谱真的移动了」。
#[test]
fn shifted_mel_moves_spectral_peak() {
    let cfg = test_cfg();
    let basis = test_basis(&cfg);
    let n = 44_100; // 1 秒
    let audio = sine(n, 1000.0, 44_100.0);
    let frames = super::mel_frame_count(n, cfg.hop_size);
    let mid = frames / 2;

    let run = |key_shift: f32| -> usize {
        let mut plans = std::collections::HashMap::new();
        let shifts = vec![super::quantize_key_shift(key_shift); frames];
        let mel = super::compute_shifted_mel(&audio, &shifts, &cfg, &basis, &mut plans).unwrap();
        peak_bin(&mel, cfg.num_mels, mid)
    };

    let base = run(0.0);
    let up = run(12.0); // +1 八度
    let down = run(-12.0);

    assert!(
        up > base,
        "+12 semitones must move the peak UP: base bin {base}, up bin {up}"
    );
    assert!(
        down < base,
        "-12 semitones must move the peak DOWN: base bin {base}, down bin {down}"
    );
    // 只做量级下界断言，避免把测试绑死在具体 mel 刻度实现上。
    assert!(
        up - base >= 8,
        "octave up should move at least 8 mel bins, moved {}",
        up - base
    );
    assert!(
        base - down >= 3,
        "octave down should move at least 3 mel bins, moved {}",
        base - down
    );
}

/// keyShift = 0 时逐帧路径必须与既有快速路径**逐样本一致**。
///
/// 【为什么必须钉住】既有工程（未画共振峰曲线）走 `mel_from_audio_fast`；
/// 若零偏移下两条路径不等，升级会让所有旧工程的渲染结果发生无谓变化，
/// 且与磁盘缓存里的旧结果对不上。
#[test]
fn zero_shift_matches_fast_path() {
    let cfg = test_cfg();
    let basis = test_basis(&cfg);
    let n = 8192;
    let audio = sine(n, 440.0, 44_100.0);
    let frames = super::mel_frame_count(n, cfg.hop_size);

    let mut plans = std::collections::HashMap::new();
    let shifts = vec![0.0f32; frames];
    let shifted = super::compute_shifted_mel(&audio, &shifts, &cfg, &basis, &mut plans).unwrap();

    // 手写快速路径的等效实现（不依赖 ORT session）。
    let pad_left = ((cfg.win_size as isize - cfg.hop_size as isize) / 2).max(0) as usize;
    let pad_right = ((cfg.win_size as isize - cfg.hop_size as isize + 1) / 2).max(0) as usize;
    let mut padded = Vec::with_capacity(pad_left + n + pad_right);
    for i in -(pad_left as isize)..0 {
        padded.push(audio[super::reflect_index(i, n)]);
    }
    padded.extend_from_slice(&audio);
    for i in n..(n + pad_right) {
        padded.push(audio[super::reflect_index(i as isize, n)]);
    }

    let window = super::hann_window(cfg.win_size);
    let mut planner = rustfft::FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(cfg.n_fft);
    let n_freqs = cfg.n_fft / 2 + 1;
    let mut expected = vec![0.0f32; cfg.num_mels * frames];
    for frame in 0..frames {
        let mut buf = vec![num_complex::Complex32::new(0.0, 0.0); cfg.n_fft];
        for i in 0..cfg.win_size {
            buf[i] = num_complex::Complex32::new(padded[frame * cfg.hop_size + i] * window[i], 0.0);
        }
        fft.process(&mut buf);
        let mut col = vec![0.0f32; n_freqs];
        for k in 0..n_freqs {
            let c = buf[k];
            col[k] = (c.re * c.re + c.im * c.im).sqrt();
        }
        for m in 0..cfg.num_mels {
            let row = &basis.row(m);
            let mut sum = 0.0f32;
            for k in 0..n_freqs {
                sum += row[k] * col[k];
            }
            expected[m * frames + frame] = super::dynamic_range_compression_ln(sum);
        }
    }

    assert_eq!(shifted.len(), expected.len());
    let mut max_err = 0.0f32;
    for (a, b) in shifted.iter().zip(expected.iter()) {
        max_err = max_err.max((a - b).abs());
    }
    assert!(
        max_err < 1e-3,
        "zero-shift path must match the fast path, max err {max_err}"
    );
}

/// 端到端：非零 keyShift 时 mel 帧数必须与快速路径一致。
///
/// `mel_from_audio_shifted` 依赖"帧数与 keyShift 无关"这一契约；若它不成立，
/// mel 与 f0 的时间轴会错位（输出整体变速/静音）。这里用真实配置对比两条路径。
#[test]
fn shifted_and_fast_paths_agree_on_frame_count() {
    let cfg = test_cfg();
    let basis = test_basis(&cfg);
    for &n in &[0usize, 100, 512, 513, 4096, 44_100, 48_000] {
        let audio = sine(n.max(1), 440.0, 44_100.0);
        let want = super::mel_frame_count(audio.len(), cfg.hop_size);

        for key_shift in [-12.0f32, -3.0, 0.0, 3.0, 12.0] {
            let shifts = vec![super::quantize_key_shift(key_shift); want];
            let mut plans = std::collections::HashMap::new();
            let mel =
                super::compute_shifted_mel(&audio, &shifts, &cfg, &basis, &mut plans).unwrap();
            assert_eq!(
                mel.len(),
                cfg.num_mels * want,
                "frames drifted at n={n}, keyShift={key_shift}"
            );
        }
    }
}

/// 窗口长度必须等于 FFT 长度 —— 这是帧数与 keyShift 无关的前提。
#[test]
fn shift_plan_window_equals_fft_length() {
    for step in -48i32..=48 {
        let k = step as f32 * KEY_SHIFT_QUANTUM_SEMITONES;
        let n_fft = shift_n_fft(k, 2048, 2048);
        let plan = super::ShiftPlan::new(k, n_fft, 2048, 512).unwrap();
        assert_eq!(
            plan.window.len(),
            plan.n_fft,
            "window len must equal n_fft at keyShift {k}"
        );
        assert_eq!(plan.frame_buf.len(), plan.n_fft);
    }
}

/// shifts 长度与帧数不符时必须报错，而不是静默产出错位的 mel。
#[test]
fn shifted_mel_rejects_wrong_shift_count() {
    let cfg = test_cfg();
    let basis = test_basis(&cfg);
    let audio = sine(8192, 440.0, 44_100.0);
    let mut plans = std::collections::HashMap::new();
    let wrong = vec![0.0f32; 3];
    assert!(super::compute_shifted_mel(&audio, &wrong, &cfg, &basis, &mut plans).is_err());
}

/// keyShift 量化必须落在有限档位上，且档位数有界。
///
/// 【为什么重要】连续曲线会让每帧产出不同的 `n_fft`，进而逐帧重建 FFT plan。
/// 量化把 plan 数收敛为档数；档数爆炸等于量化失效。
#[test]
fn key_shift_quantization_buckets_are_bounded() {
    // ±12 半音、步长 1/4 → 97 档
    let expected = (24.0 / KEY_SHIFT_QUANTUM_SEMITONES) as usize + 1;
    assert_eq!(expected, 97);

    let mut nffts = std::collections::HashSet::new();
    // 扫过整个值域，步长远小于量化步长，模拟连续曲线
    let mut x = -12.0f32;
    while x <= 12.0 + 1e-6 {
        let q = quantize_key_shift(x);
        assert!(
            (q / KEY_SHIFT_QUANTUM_SEMITONES).fract().abs() < 1e-4,
            "quantized value {q} is off-grid"
        );
        nffts.insert(shift_n_fft(q, 2048, 2048));
        x += 0.001;
    }
    assert!(
        nffts.len() <= 97,
        "distinct n_fft values {} exceeds bucket count",
        nffts.len()
    );
}

/// 非有限输入必须收敛到 0，不得产生 NaN 档位。
#[test]
fn key_shift_quantization_handles_non_finite() {
    assert_eq!(quantize_key_shift(f32::NAN), 0.0);
    assert_eq!(quantize_key_shift(f32::INFINITY), 0.0);
    assert_eq!(quantize_key_shift(f32::NEG_INFINITY), 0.0);
}

/// `shift_n_fft` 恒 >= 4（rustfft 可用性下限），且随 keyShift 单调。
#[test]
fn shift_n_fft_is_safe_and_monotonic() {
    assert_eq!(shift_n_fft(0.0, 2048, 2048), 2048);
    assert!(shift_n_fft(-12.0, 2048, 2048) >= 4);
    assert!(shift_n_fft(12.0, 2048, 2048) >= 4);
    // 极端值不得 panic / 归零
    assert!(shift_n_fft(-999.0, 2048, 2048) >= 4);
    assert!(shift_n_fft(999.0, 2048, 2048) >= 4);

    let mut prev = 0usize;
    for step in -48i32..=48 {
        let k = step as f32 * KEY_SHIFT_QUANTUM_SEMITONES;
        let n = shift_n_fft(k, 2048, 2048);
        assert!(n >= prev, "not monotonic at keyShift {k}: {n} < {prev}");
        prev = n;
    }
}

/// 帧数必须与 keyShift 无关。
///
/// 【为什么必须钉住】`ShiftPlan` 要求窗长 == FFT 长度；只有满足该等式，
/// `frames = 1 + (n - hop) / hop` 才与 `factor` 无关。若帧数随曲线变化，
/// mel 与 f0 的时间轴会错位，输出整体变速。
#[test]
fn mel_frame_count_is_shift_invariant() {
    for &n in &[0usize, 100, 512, 513, 4096, 44_100] {
        let base = mel_frame_count(n, 512);
        for step in -48i32..=48 {
            let k = step as f32 * KEY_SHIFT_QUANTUM_SEMITONES;
            let nfft = shift_n_fft(k, 2048, 2048);
            // 窗长 == FFT 长度时，padded = n + nfft - hop，
            // frames = 1 + (padded - nfft) / hop = 1 + (n - hop) / hop
            let frames = if n < 512 { 1 } else { 1 + (n - 512) / 512 };
            assert_eq!(
                frames, base,
                "frame count changed for n={n}, keyShift={k}, nfft={nfft}"
            );
        }
    }
}

/// 符号契约：**正 cents → 正 keyShift → 共振峰上移**。
///
/// 【为什么必须钉住】这个符号极易写反（OpenUtau 的 `gender` 与
/// `formant_shift_cents` 符号**相反**）。mel 基按原始 n_fft 建立，而
/// `nfft_new = round(n_fft * 2^(k/12))`，频率 f 的内容被基读成
/// `f * 2^(k/12)` ⇒ k>0 时内容出现在更高的频率 ⇒ 上移。
#[test]
fn formant_shift_sign_is_positive_up() {
    let curve = |_: f64| -> f32 { 1200.0 }; // +1200 cents
    let shifts = formant_shifts_for_frames(&curve, 0.0, 0.01, 4);
    assert_eq!(shifts.len(), 4);
    for s in shifts {
        assert!(
            (s - 12.0).abs() < 1e-4,
            "+1200 cents must map to keyShift +12 (formant UP), got {s}"
        );
        assert!(shift_n_fft(s, 2048, 2048) > 2048, "n_fft must grow for +12");
    }

    let curve_down = |_: f64| -> f32 { -1200.0 };
    let shifts = formant_shifts_for_frames(&curve_down, 0.0, 0.01, 4);
    for s in shifts {
        assert!(
            (s + 12.0).abs() < 1e-4,
            "-1200 cents must map to keyShift -12 (formant DOWN), got {s}"
        );
        assert!(
            shift_n_fft(s, 2048, 2048) < 2048,
            "n_fft must shrink for -12"
        );
    }
}

/// 越界/非有限曲线值必须在换算入口拉回合法档位。
///
/// 【为什么必须钉住】工程文件是外部输入：1e9 cents 换算成极端 keyShift 后，
/// `shift_n_fft` 把分析窗退化到下限 n_fft=4（bin_scale 放大数百倍），受影响
/// 帧静默产出垃圾 mel —— 拉回 ±1200 档位后同样的曲线只会给出最大合法偏移。
#[test]
fn formant_shifts_clamp_out_of_range_curve_values() {
    let curve_up = |_: f64| -> f32 { 1.0e9 };
    let shifts = formant_shifts_for_frames(&curve_up, 0.0, 0.01, 4);
    assert!(shifts.iter().all(|&s| (s - 12.0).abs() < 1e-4));

    let curve_down = |_: f64| -> f32 { -1.0e9 };
    let shifts = formant_shifts_for_frames(&curve_down, 0.0, 0.01, 4);
    assert!(shifts.iter().all(|&s| (s + 12.0).abs() < 1e-4));

    // 非有限值归零（quantize_key_shift 的既有语义），不得产出极端档位。
    let curve_nan = |_: f64| -> f32 { f32::NAN };
    let shifts = formant_shifts_for_frames(&curve_nan, 0.0, 0.01, 4);
    assert!(shifts.iter().all(|&s| s == 0.0));
}

/// 曲线按绝对时间采样，且量化生效。
#[test]
fn formant_shifts_sample_by_absolute_time() {
    // 前半 +600 cents、后半 -600 cents（按绝对时间 0.05s 分界）
    let curve = |t: f64| -> f32 {
        if t < 0.05 {
            600.0
        } else {
            -600.0
        }
    };
    // start_sec = 0, hop = 0.01s → 帧 0..4 在分界前，帧 5..9 在分界后
    let shifts = formant_shifts_for_frames(&curve, 0.0, 0.01, 10);
    for (i, &s) in shifts.iter().enumerate() {
        let want = if i < 5 { 6.0 } else { -6.0 };
        assert!(
            (s - want).abs() < 1e-4,
            "frame {i}: expected keyShift {want}, got {s}"
        );
    }

    // 起点偏移后采样窗口随之平移
    let shifted = formant_shifts_for_frames(&curve, 0.05, 0.01, 4);
    for s in shifted {
        assert!(
            (s + 6.0).abs() < 1e-4,
            "expected -6 after start offset, got {s}"
        );
    }
}

/// mel stretch 对齐收尾：补零前内容末端平滑落到 ≈0，补零区从 ≈0 开始，
/// 边界不再有单帧硬切（修复"HiFiGAN Mel Stretch 尾部 Click"的根因）。
#[test]
fn align_pads_short_output_with_smooth_tail() {
    let mut out = vec![1.0f32; 100];
    // 内容 100 → 目标 250，收尾 50：末尾从 1 平滑降到 ~0.02，然后补零。
    smooth_tail_then_align(&mut out, 250, 50);
    assert_eq!(out.len(), 250);
    // 前半保持原样
    assert_eq!(out[0], 1.0);
    assert_eq!(out[49], 1.0);
    // 收尾严格单调递减
    for i in 50..99 {
        assert!(
            out[i] > out[i + 1],
            "tail must be strictly decreasing at {i}: {} vs {}",
            out[i],
            out[i + 1]
        );
    }
    // 末帧（收尾终点）与补零区起点都 ≈0
    assert!(out[99].abs() < 0.03, "last content frame: {}", out[99]);
    assert_eq!(out[100], 0.0);
    assert_eq!(out[249], 0.0);
}

#[test]
fn align_truncates_long_output_on_smooth_tail() {
    let mut out = vec![1.0f32; 300];
    // 内容 300 → 目标 200，收尾 50：截断点落在收尾末端（≈0），
    // 尾后即输出边界 —— 与组装层后续 pad/truncate 的切点一致。
    smooth_tail_then_align(&mut out, 200, 50);
    assert_eq!(out.len(), 200);
    assert_eq!(out[0], 1.0);
    assert_eq!(out[149], 1.0);
    for i in 150..199 {
        assert!(
            out[i] > out[i + 1],
            "tail must be strictly decreasing at {i}: {} vs {}",
            out[i],
            out[i + 1]
        );
    }
    assert!(out[199].abs() < 0.03, "truncated edge: {}", out[199]);
}

#[test]
fn align_exact_length_is_untouched() {
    let mut out = vec![0.5f32; 120];
    smooth_tail_then_align(&mut out, 120, 50);
    assert_eq!(out.len(), 120);
    assert!(out.iter().all(|&v| (v - 0.5).abs() < 1e-6));
}

#[test]
fn align_tiny_ramp_degrades_gracefully() {
    // ramp 过小（或不合理输入）时不得 panic/破坏长度。
    let mut out = vec![1.0f32; 4];
    smooth_tail_then_align(&mut out, 2, 0);
    assert_eq!(out.len(), 2);
    let mut out2 = vec![1.0f32; 2];
    smooth_tail_then_align(&mut out2, 6, 4);
    assert_eq!(out2.len(), 6);
}

// ─── 分块参数（与编辑延迟契约）────────────────────────────────────────

/// 默认块大小必须保持在实测甜点区间内。
///
/// 【为什么钉住】该值同时决定**冷渲染吞吐**与**改一个音后的重渲染量**，
/// 且输出波形会随它改变（不同块大小差异为纯相位，`RENDER_PIPELINE_VERSION`
/// 需同步递增）。实测（60s clip、CoreML、预热后、曲线按块切片）：
///
/// | 块大小 | 冷渲染 | 改 1 秒后 |
/// |---|---|---|
/// | 4096 帧 | 36.9 ms | 996.6 ms |
/// | 512 帧  | 36.3 ms | 283.8 ms |
/// | 256 帧  | 36.9 ms | 3156.6 ms |
///
/// 512 帧冷渲染与 4096 帧持平、编辑延迟约 1/3.5；256 帧反而急剧劣化
/// （块数过多，固定开销与残余块占比上升）。故默认应落在 [256, 1024]，
/// 且不得回到 4096。
#[test]
fn default_chunk_frames_stay_in_the_measured_sweet_spot() {
    let d = super::CHUNK_MAX_FRAMES_DEFAULT;
    assert!(
        (256..=1024).contains(&d),
        "default chunk {d} frames is outside the measured sweet spot [256, 1024]"
    );
    // 47.6s/块（4096 帧）会让 60s clip 只有 2 块，改一小段近乎整段重推理。
    assert!(
        d < 4096,
        "must not regress to the 4096-frame (47.6s) chunking that caused long edit waits"
    );
    // 每块时长（hop=512, sr=44100）
    let secs = d as f64 * 512.0 / 44_100.0;
    assert!(
        (2.0..=12.0).contains(&secs),
        "chunk duration {secs:.2}s should stay in a sane range"
    );
}

/// 声码器的烟测探针长度必须等于生产推理长度。
///
/// 【为什么必须钉住】这两个数分居两个模块，历史上**各自改过**：分块从
/// 4096 帧降到 512 帧（v6）时，烟测探针停在 4096 —— 于是烟测要求 GPU 一次
/// 合成 47.6 s 音频，比生产里任何一次推理都大 8 倍。实测（Intel UHD
/// Graphics，device_id=1）：探针 10 s 内不返回 → 被判为"首次推理挂起" →
/// 整个进程的 DirectML 被禁用 → 基准测试的 DirectML 分支静默退化成 CPU。
///
/// 探针不需要"更大更保险"：它要证明的是"这个 EP 能在**生产形状**上跑通
/// 一次推理"，而生产形状必然合法。
#[test]
fn vocoder_smoke_probe_matches_the_render_chunk() {
    assert_eq!(
        crate::vocoder_ort_session::VOCODER_SMOKE_FRAMES,
        super::CHUNK_MAX_FRAMES_DEFAULT,
        "the vocoder smoke probe must be exactly one production chunk",
    );
}

// ─── 分块时间窗的采样率域（曾因混淆而真实出错）──────────────────────

/// 块的时间窗必须经**秒**换算到输出采样率，而不是把模型域样本数直接
/// 当成输出域帧号。
///
/// 【曾经的真实 bug】调用方用 `seg_start + mel_start * 512` 计算哈希窗口，
/// 其中 `seg_start` 是**输出采样率**的帧号，而 `mel_start * 512` 是
/// **模型采样率**（44100）的样本数。二者只在输出也是 44100 时相等；
/// 在 48000（Windows WASAPI 共享模式等常见默认）下窗口会错位约 8%，
/// 使每个块的尾部落在自己的哈希窗口之外 —— 编辑该处不会让渲染它的块失效，
/// 于是命中陈旧音频，正是"改一小段却听到旧声音"的成因。
#[test]
fn chunk_time_span_uses_model_domain_then_converts_through_seconds() {
    let model_sr = 44_100.0f64;
    let hop = 512usize;
    let hop_sec = hop as f64 / model_sr;

    // mel 帧 [512, 1024) 的绝对时间窗
    let (lo, hi) = super::chunk_time_span(0.0, hop_sec, 512, 1024);
    assert!((lo - 512.0 * hop_sec).abs() < 1e-12, "lo={lo}");
    assert!((hi - 1024.0 * hop_sec).abs() < 1e-12, "hi={hi}");

    // 48000 输出下，正确帧号 = 秒 × 输出采样率
    let out_sr = 48_000.0f64;
    let correct = (lo * out_sr) as u64;
    assert_eq!(correct, (512.0 * hop_sec * out_sr) as u64);

    // 错误做法（模型域样本数直接当输出域帧号）会得到显著不同的值
    let wrong = (512 * hop) as u64;
    assert_ne!(
        correct, wrong,
        "output-rate frame number must differ from the model-domain sample count"
    );
    // 偏差约 8%（48000/44100 - 1），即约一个块的尾部长度量级
    let rel = (correct as f64 - wrong as f64).abs() / correct as f64;
    assert!(rel > 0.05, "expected a large (>5%) discrepancy, got {rel}");

    // start_sec 不为 0（片段不在时间轴原点）时同样成立
    let (lo2, _) = super::chunk_time_span(3.0, hop_sec, 512, 1024);
    assert!((lo2 - (3.0 + 512.0 * hop_sec)).abs() < 1e-12);
}
