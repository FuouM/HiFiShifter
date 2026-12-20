use super::*;

/// 内存信号源：按固定块长喂数据，让分块逻辑脱离文件系统可测。
struct MemorySource {
    rate: u32,
    channels: u16,
    samples: Vec<f32>,
    block_frames: usize,
}

impl SampleSource for MemorySource {
    fn for_each_block(
        &mut self,
        on_block: &mut dyn FnMut(&[f32], u32, u16) -> Result<(), String>,
    ) -> Result<(), String> {
        let ch = (self.channels.max(1)) as usize;
        let block = self.block_frames.max(1) * ch;
        let mut start = 0usize;
        while start < self.samples.len() {
            let end = (start + block).min(self.samples.len());
            on_block(&self.samples[start..end], self.rate, self.channels)?;
            start = end;
        }
        Ok(())
    }
}

/// 过零率检测器：与 ONNX 无关、确定性、每帧 O(窗长)。
///
/// 用它而不是 FCPE，是为了让测试在没有模型的环境下也能跑，并把「分块/拼接是否
/// 走样」与「模型推理是否精确」两件事分开 —— 前者才是这里要验证的。
struct ZeroCrossEstimator;

impl PitchEstimator for ZeroCrossEstimator {
    fn estimate(
        &self,
        mono: &[f32],
        sample_rate: u32,
        frame_period_ms: f64,
    ) -> Result<Vec<f64>, String> {
        let sr = sample_rate.max(1) as f64;
        let hop_f = (frame_period_ms.max(0.1) / 1000.0) * sr;
        // 与 `compute_frame_levels` 同一帧栅格定义，便于两者对位比较。
        let total = (((mono.len() as f64) / hop_f) - 1e-9).ceil().max(1.0) as usize;
        let win = ((0.02 * sr).round() as usize).max(2);
        let mut out = Vec::with_capacity(total);
        for j in 0..total {
            let center = (j as f64) * hop_f + hop_f * 0.5;
            let start = (center - win as f64 * 0.5).max(0.0) as usize;
            let end = ((center + win as f64 * 0.5) as usize).min(mono.len());
            if end <= start + 2 {
                out.push(0.0);
                continue;
            }
            let seg = &mono[start..end];
            let mut crossings = 0usize;
            for i in 1..seg.len() {
                if (seg[i - 1] < 0.0) != (seg[i] < 0.0) {
                    crossings += 1;
                }
            }
            let secs = seg.len() as f64 / sr;
            out.push(if crossings >= 2 {
                crossings as f64 / (2.0 * secs)
            } else {
                0.0
            });
        }
        Ok(out)
    }
}

/// 线性扫频正弦（`f0` → `f1` Hz），幅度留足余量避免削顶。
fn chirp(rate: u32, secs: f64, f0: f64, f1: f64) -> Vec<f32> {
    let n = (rate as f64 * secs) as usize;
    let mut phase = 0.0f64;
    (0..n)
        .map(|i| {
            let t = i as f64 / rate as f64;
            let f = f0 + (f1 - f0) * (t / secs);
            phase += 2.0 * std::f64::consts::PI * f / rate as f64;
            (0.7 * phase.sin()) as f32
        })
        .collect()
}

/// 左右相同 → 降混结果与输入 mono 一致，便于直接比对。
fn stereo(mono: &[f32]) -> Vec<f32> {
    mono.iter().flat_map(|&v| [v, v]).collect()
}

fn run_chunked(
    samples: &[f32],
    rate: u32,
    channels: u16,
    chunk_sec: f64,
    ctx_sec: f64,
    want_pitch: bool,
) -> StreamedPitch {
    let mut source = MemorySource {
        rate,
        channels,
        samples: samples.to_vec(),
        block_frames: 4096,
    };
    let estimator = ZeroCrossEstimator;
    let params = StreamParams {
        analysis_rate: rate,
        frame_period_ms: 5.0,
        want_pitch,
        chunking: Chunking { chunk_sec, ctx_sec },
        estimator: &estimator,
        cancelled: &|| false,
    };
    analyze_streaming(&mut source, &params).expect("streaming analysis failed")
}

/// 整份参考：与分块路径同一套降混 / 去直流 / 电平口径，只是不切块。
fn reference_level_and_f0(samples: &[f32], rate: u32, channels: u16) -> (Vec<f32>, Vec<f64>) {
    let ch = channels.max(1) as usize;
    let frames = samples.len() / ch;
    let mut mono: Vec<f32> = Vec::with_capacity(frames);
    for f in 0..frames {
        let base = f * ch;
        let mut acc = 0.0f32;
        for c in 0..ch {
            acc += samples[base + c];
        }
        mono.push(acc / ch as f32);
    }
    let mean = mono.iter().map(|&v| v as f64).sum::<f64>() / mono.len().max(1) as f64;
    let peak = mono
        .iter()
        .map(|&v| (v as f64).abs())
        .fold(0.0f64, f64::max);
    let max_abs = (peak - mean).abs().max(peak.abs());
    let scale = if max_abs > 1.0 { 1.0 / max_abs } else { 1.0 };

    let dc_removed: Vec<f32> = mono.iter().map(|&v| (v as f64 - mean) as f32).collect();
    let level = crate::pitch_clip::compute_frame_levels(&dc_removed, rate, 5.0);

    let normalized: Vec<f32> = mono
        .iter()
        .map(|&v| (((v as f64 - mean) * scale) as f32).clamp(-1.0, 1.0))
        .collect();
    let f0 = ZeroCrossEstimator
        .estimate(&normalized, rate, 5.0)
        .expect("reference estimate failed");
    (level, f0)
}

#[test]
fn alignment_step_matches_known_rates() {
    // 44.1 kHz + 5 ms：220.5 源帧/分析帧 → 最小公共整数步长 441（= 2 帧）。
    assert_eq!(alignment_step(220.5), 441);
    // 48 kHz + 5 ms：240 源帧/分析帧，本身就是整数。
    assert_eq!(alignment_step(240.0), 240);
    // 22.05 kHz + 5 ms：110.25 → 441（= 4 帧）。
    assert_eq!(alignment_step(110.25), 441);
}

/// 电平曲线是逐帧从信号算出的确定量（20 ms 窗峰值）。若分块的帧区间发生
/// 重叠、遗漏或整体错位，窗口覆盖的样本就变了，数值必然对不上 —— 因此这是
/// 对「块边界对齐」最直接的逐位验证。
#[test]
fn chunked_level_is_bit_identical_to_whole_file() {
    let rate = 44_100u32;
    let mono = chirp(rate, 3.0, 200.0, 500.0);
    let samples = stereo(&mono);

    let (ref_level, _) = reference_level_and_f0(&samples, rate, 2);
    // 0.5 s 块 + 0.05 s 上下文 → 3 秒信号上跨越多个块边界。
    let streamed = run_chunked(&samples, rate, 2, 0.5, 0.05, false);

    assert_eq!(
        streamed.level.len(),
        ref_level.len(),
        "chunked level frame count differs from whole-file"
    );
    assert_eq!(
        streamed.level, ref_level,
        "chunked level diverged from whole-file: frame alignment is broken"
    );
}

/// 更极端的切分（0.2 s 块 + 0.3 s 上下文：上下文比块还长，相邻窗口大幅重叠）
/// 同样必须与整份结果一致。
#[test]
fn overlapping_context_still_matches_whole_file() {
    let rate = 44_100u32;
    let mono = chirp(rate, 2.0, 220.0, 440.0);
    let samples = stereo(&mono);

    let (ref_level, _) = reference_level_and_f0(&samples, rate, 2);
    let streamed = run_chunked(&samples, rate, 2, 0.2, 0.3, false);

    assert_eq!(streamed.level.len(), ref_level.len());
    assert_eq!(streamed.level, ref_level);
}

/// 音高曲线在**块边界**处必须与整份结果一致。
///
/// 电平的逐位相等已经证明帧区间不重不漏，这里进一步验证音高检测在边界附近
/// 看到的邻域是真实音频：检测窗口横跨块边界时，若上下文缺失（例如用零填充或
/// 只用块内数据），边界处的 f0 会明显偏离整份结果。
#[test]
fn chunked_pitch_matches_whole_file_at_chunk_boundaries() {
    let rate = 44_100u32;
    let mono = chirp(rate, 3.0, 400.0, 800.0);
    let samples = stereo(&mono);

    let (_, ref_f0) = reference_level_and_f0(&samples, rate, 2);
    let streamed = run_chunked(&samples, rate, 2, 0.5, 0.05, true);

    assert_eq!(streamed.f0_hz.len(), ref_f0.len());

    let mut worst = 0.0f64;
    let mut sum = 0.0f64;
    let mut counted = 0usize;
    for (a, b) in streamed.f0_hz.iter().zip(ref_f0.iter()) {
        if *b <= 1.0 || *a <= 1.0 {
            continue;
        }
        let rel = ((a - b) / b).abs();
        worst = worst.max(rel);
        sum += rel;
        counted += 1;
    }
    assert!(counted > 100, "too few voiced frames to compare");
    let mean = sum / counted as f64;
    assert!(mean < 0.01, "mean relative f0 error {mean} too large");
    assert!(worst < 0.05, "worst relative f0 error {worst} too large");

    // 0.5 s 块 @ 5 ms 帧 → 每块 100 帧，边界落在 100 的整数倍处。
    // 边界两侧各看 ±4 帧：这些帧的检测窗口横跨块边界，最依赖上下文。
    let frames_per_chunk = 100usize;
    let mut boundary_checked = 0usize;
    for k in 1..(streamed.f0_hz.len() / frames_per_chunk) {
        let center = k * frames_per_chunk;
        for j in center.saturating_sub(4)..(center + 4).min(ref_f0.len()) {
            let (a, b) = (streamed.f0_hz[j], ref_f0[j]);
            if b <= 1.0 || a <= 1.0 {
                continue;
            }
            boundary_checked += 1;
            let rel = ((a - b) / b).abs();
            assert!(
                    rel < 0.05,
                    "f0 diverges by {rel:.4} at chunk boundary frame {j} (chunked {a:.1} vs whole {b:.1})"
                );
        }
    }
    assert!(
        boundary_checked > 20,
        "boundary check did not actually cover enough frames ({boundary_checked})"
    );
}

/// 分块路径与整份路径的帧数必须一致（不重不漏），覆盖多种长度以跨越不同的
/// 尾块形态。
#[test]
fn chunked_and_whole_agree_on_frame_count() {
    let rate = 44_100u32;
    for secs in [0.4f64, 1.0, 2.5, 7.0] {
        let mono = chirp(rate, secs, 200.0, 400.0);
        let samples = stereo(&mono);
        let (ref_level, _) = reference_level_and_f0(&samples, rate, 2);
        let streamed = run_chunked(&samples, rate, 2, 0.5, 0.05, false);
        assert_eq!(
            streamed.level.len(),
            ref_level.len(),
            "frame count mismatch at {secs}s"
        );
    }
}

/// 取消应在块间生效：返回已收集的部分并置位 `cancelled`，而不是跑完整份。
#[test]
fn cancellation_stops_early_and_flags_result() {
    let rate = 44_100u32;
    let mono = chirp(rate, 4.0, 200.0, 400.0);
    let samples = stereo(&mono);

    let mut source = MemorySource {
        rate,
        channels: 2,
        samples: samples.clone(),
        block_frames: 4096,
    };
    let estimator = ZeroCrossEstimator;
    // 第二次查询开始返回"已取消"。
    let calls = std::cell::Cell::new(0usize);
    let cancelled = || {
        let n = calls.get() + 1;
        calls.set(n);
        n > 2
    };
    let params = StreamParams {
        analysis_rate: rate,
        frame_period_ms: 5.0,
        want_pitch: false,
        chunking: Chunking {
            chunk_sec: 0.5,
            ctx_sec: 0.05,
        },
        estimator: &estimator,
        cancelled: &cancelled,
    };
    let result = analyze_streaming(&mut source, &params).expect("should not error on cancel");

    assert!(result.cancelled, "cancellation flag not set");
    let full = run_chunked(&samples, rate, 2, 0.5, 0.05, false);
    assert!(
        result.level.len() < full.level.len(),
        "cancelled run produced the full curve ({} vs {})",
        result.level.len(),
        full.level.len()
    );
}

/// 源参数中途改变（容器内采样率变化）必须报错，而不是静默产出错位数据。
#[test]
fn mid_stream_parameter_change_is_an_error() {
    struct ChangingSource;
    impl SampleSource for ChangingSource {
        fn for_each_block(
            &mut self,
            on_block: &mut dyn FnMut(&[f32], u32, u16) -> Result<(), String>,
        ) -> Result<(), String> {
            on_block(&[0.0f32; 2048], 44_100, 2)?;
            on_block(&[0.0f32; 2048], 48_000, 2)?;
            Ok(())
        }
    }
    let estimator = ZeroCrossEstimator;
    let params = StreamParams {
        analysis_rate: 44_100,
        frame_period_ms: 5.0,
        want_pitch: false,
        chunking: Chunking {
            chunk_sec: 0.5,
            ctx_sec: 0.05,
        },
        estimator: &estimator,
        cancelled: &|| false,
    };
    let err = analyze_streaming(&mut ChangingSource, &params)
        .expect_err("rate change should be rejected");
    assert!(
        err.contains("changed mid-stream"),
        "unexpected error: {err}"
    );
}

// ── Phase 4：峰值工作集必须与素材长度解耦 ──────────────────────────────

/// 廉价方波：内存测试只关心"跑了多少分配"，不关心检测精度，因此避免
/// 逐样本 `sin()` 的开销（数千万样本下那会拖慢基准本身）。
fn square(rate: u32, secs: f64, period_hz: f64) -> Vec<f32> {
    let n = (rate as f64 * secs) as usize;
    let half = ((rate as f64 / period_hz) * 0.5).max(1.0) as usize;
    (0..n)
        .map(|i| {
            if (i / half).is_multiple_of(2) {
                0.6
            } else {
                -0.6
            }
        })
        .collect()
}

/// 借用式信号源：基准里的大素材不应被再克隆一份（那会污染测量）。
struct BorrowedSource<'a> {
    rate: u32,
    channels: u16,
    samples: &'a [f32],
    block_frames: usize,
}

impl SampleSource for BorrowedSource<'_> {
    fn for_each_block(
        &mut self,
        on_block: &mut dyn FnMut(&[f32], u32, u16) -> Result<(), String>,
    ) -> Result<(), String> {
        let ch = (self.channels.max(1)) as usize;
        let block = self.block_frames.max(1) * ch;
        let mut start = 0usize;
        while start < self.samples.len() {
            let end = (start + block).min(self.samples.len());
            on_block(&self.samples[start..end], self.rate, self.channels)?;
            start = end;
        }
        Ok(())
    }
}

fn measure_stream_peak(samples: &[f32], rate: u32, channels: u16) -> usize {
    let estimator = ZeroCrossEstimator;
    let params = StreamParams {
        analysis_rate: rate,
        frame_period_ms: 5.0,
        want_pitch: true,
        // 生产默认：30 s 块 + 0.3 s 上下文。
        chunking: Chunking {
            chunk_sec: 30.0,
            ctx_sec: 0.3,
        },
        estimator: &estimator,
        cancelled: &|| false,
    };
    let mut source = BorrowedSource {
        rate,
        channels,
        samples,
        block_frames: 8192,
    };
    let (result, peak) =
        crate::alloc_probe::measure_peak_alloc(|| analyze_streaming(&mut source, &params));
    result.expect("analysis failed");
    peak
}

/// 峰值工作集必须由**块长**决定，而不是素材长度：这是本模块存在的全部理由。
///
/// `#[ignore]`：分配计数器是进程级的，必须独占运行。手动执行：
///   cargo test --lib -- --ignored --test-threads=1 pitch_memory
#[test]
#[ignore]
fn pitch_memory_peak_is_bounded_and_independent_of_source_length() {
    let rate = 44_100u32;
    let channels = 2u16;

    // 60 s 与 240 s（4×）：若峰值仍与长度线性相关，后者会接近 4 倍。
    let short = stereo(&square(rate, 60.0, 300.0));
    let long = stereo(&square(rate, 240.0, 300.0));
    let long_source_bytes = long.len() * std::mem::size_of::<f32>();

    let short_peak = measure_stream_peak(&short, rate, channels);
    let long_peak = measure_stream_peak(&long, rate, channels);

    println!(
        "chunked peak: 60s = {} MiB, 240s = {} MiB (source 240s = {} MiB)",
        short_peak / (1024 * 1024),
        long_peak / (1024 * 1024),
        long_source_bytes / (1024 * 1024),
    );

    // (1) 峰值必须由块长决定：一块的工作集 = staged（源采样率交错）+ 重采样副本
    //     + 单声道 + 去直流副本 ≈ 3×块字节数。给 4 倍余量以容纳输出累积器与
    //     分配器碎片，但绝不允许它随素材长度走。
    let chunk_bytes = (30.0 * rate as f64) as usize * channels as usize * 4;
    assert!(
        long_peak < chunk_bytes * 4,
        "peak {long_peak} B exceeds the chunk-derived bound {} B",
        chunk_bytes * 4
    );

    // (2) 峰值必须**远小于**素材样本量：素材比一块长 8 倍，因此若没有流式化，
    //     峰值至少要与样本量同量级。
    assert!(
        long_peak * 2 < long_source_bytes,
        "peak {long_peak} B is not well below the {long_source_bytes} B of source samples"
    );

    // (3) 4 倍素材长度不应带来成比例的峰值增长。输出曲线随长度增长（那是必须
    //     留下的结果，240 s ≈ 0.5 MB），所以给 1.6 倍余量；线性增长会是 ~4 倍。
    assert!(
        long_peak < short_peak * 16 / 10,
        "peak grew with source length: {short_peak} B -> {long_peak} B"
    );
}
