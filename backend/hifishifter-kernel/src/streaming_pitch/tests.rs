use super::*;

/// In-memory source feeding fixed-size blocks, so chunking is testable without a filesystem.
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

/// Zero-crossing detector: ONNX-free, deterministic, O(window) per frame. Used instead of FCPE
/// so tests run without a model and chunking correctness is separate from model accuracy.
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
        // Same frame grid as `compute_frame_levels`, so the two compare frame by frame.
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

/// Linear sine sweep (`f0` -> `f1` Hz) with headroom to avoid clipping.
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

/// Identical L/R => downmix equals the input mono, easy to compare directly.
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

/// Whole-signal reference: same downmix / DC removal / level definition as the chunked path,
/// without chunking.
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
    let level = crate::pitch_analysis::clip_analysis::compute_frame_levels(&dc_removed, rate, 5.0);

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
    // 44.1 kHz + 5 ms: 220.5 source frames per analysis frame -> step 441 (2 frames).
    assert_eq!(alignment_step(220.5), 441);
    // 48 kHz + 5 ms: 240 source frames per analysis frame, already an integer.
    assert_eq!(alignment_step(240.0), 240);
    // 22.05 kHz + 5 ms: 110.25 -> 441 (4 frames).
    assert_eq!(alignment_step(110.25), 441);
}

/// The level curve is deterministic per frame (20 ms window peak). Overlapping, missing or
/// shifted chunk frame ranges change the covered samples, so this is the most direct
/// bit-exact check of chunk boundary alignment.
#[test]
fn chunked_level_is_bit_identical_to_whole_file() {
    let rate = 44_100u32;
    let mono = chirp(rate, 3.0, 200.0, 500.0);
    let samples = stereo(&mono);

    let (ref_level, _) = reference_level_and_f0(&samples, rate, 2);
    // 0.5 s chunks + 0.05 s context -> a 3 s signal crosses several chunk boundaries.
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

/// Even a more extreme split (0.2 s chunks + 0.3 s context: context longer than the chunk,
/// heavy window overlap) must match the whole-signal result.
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

/// The pitch curve must match the whole-signal result at chunk boundaries. Exact level
/// equality already proves frame ranges neither overlap nor gap; this checks the detector sees
/// real audio near boundaries (missing context would shift f0 there).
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

    // 0.5 s chunk @ 5 ms frames -> 100 frames per chunk; boundaries at multiples of 100.
    // Look at +-4 frames around each boundary: their detection windows span it.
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

/// Chunked and whole-signal frame counts must match (no overlap, no gap) across several
/// lengths covering different tail-chunk shapes.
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

/// Cancellation takes effect between chunks: returns what was collected and sets `cancelled`.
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
    // From the second query on it reports "cancelled".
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

/// A mid-stream source parameter change (sample rate inside the container) must error rather
/// than silently produce misaligned data.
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

// -- Phase 4: peak working set must be independent of material length --

/// Cheap square wave: the memory test measures allocations, not accuracy, so it avoids
/// per-sample `sin()` (which would slow the benchmark itself at tens of millions of samples).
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

/// Borrowing source: the large benchmark material must not be cloned again (it would skew
/// the measurement).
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
        // Production default: 30 s chunks + 0.3 s context.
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

/// The peak working set must be set by the chunk length, not the material length (the reason
/// this module exists).
///
/// `#[ignore]`: the allocation counter is process-wide and needs exclusive running. Run manually:
///   cargo test --lib -- --ignored --test-threads=1 pitch_memory
#[test]
#[ignore]
fn pitch_memory_peak_is_bounded_and_independent_of_source_length() {
    let rate = 44_100u32;
    let channels = 2u16;

    // 60 s and 240 s (4x): if the peak still scaled with length the latter would be ~4x.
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

    // (1) The peak is set by the chunk length: one chunk's working set = staged (interleaved
    //     source rate) + resampled copy + mono + DC-removed copy ~ 3x chunk bytes. 4x leaves
    //     room for the output accumulator and allocator fragmentation, never length-dependent.
    let chunk_bytes = (30.0 * rate as f64) as usize * channels as usize * 4;
    assert!(
        long_peak < chunk_bytes * 4,
        "peak {long_peak} B exceeds the chunk-derived bound {} B",
        chunk_bytes * 4
    );

    // (2) The peak must be far below the material's sample volume: the material is 8x a chunk,
    //     so without streaming the peak would be on the order of the sample volume.
    assert!(
        long_peak * 2 < long_source_bytes,
        "peak {long_peak} B is not well below the {long_source_bytes} B of source samples"
    );

    // (3) 4x material length must not grow the peak proportionally. The output curve does grow
    //     with length (240 s ~ 0.5 MB), hence 1.6x margin; linear growth would be ~4x.
    assert!(
        long_peak < short_peak * 16 / 10,
        "peak grew with source length: {short_peak} B -> {long_peak} B"
    );
}
