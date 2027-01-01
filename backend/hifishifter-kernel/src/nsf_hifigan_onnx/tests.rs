use std::sync::Arc;

use super::chunking::smooth_tail_then_align;
use super::mel::KEY_SHIFT_QUANTUM_SEMITONES;
use super::{formant_shifts_for_frames, mel_frame_count, quantize_key_shift, shift_n_fft};

/// The model digest must be cached lazily and equal a fresh file read. It enters the whole-clip
/// render key: uncached it re-reads all weights on command/snapshot paths; decoupled from the
/// file, old PCM would keep hitting after a model swap.
#[test]
fn model_digest_is_cached_and_matches_the_files() {
    let first = super::model_digest_cached();
    let second = super::model_digest_cached();
    assert_eq!(first, second, "digest must be cached, not recomputed");

    // The model normally exists in the dev tree; if not, the digest is None (a legal degradation).
    if let Some(cached) = first {
        let (onnx, cfg) =
            super::model_paths::resolve_model_paths().expect("digest implies paths resolve");
        let expected = super::session::digest_model_files(&onnx, &cfg)
            .expect("digest implies files are readable")
            .to_hex()
            .to_string();
        assert_eq!(cached, expected, "cached digest must match a fresh read");
    }
}

/// Read-only capability polling must not implicitly start model threads; real synthesis is still
/// the TLS load path's job.
#[test]
fn availability_query_does_not_start_model_prewarm() {
    let started = super::prewarm::PREWARM.started();
    let session_exists = super::session::SESSION.is_initialized();
    for _ in 0..1000 {
        let _ = super::is_available();
    }
    assert_eq!(super::prewarm::PREWARM.started(), started);
    assert_eq!(super::session::SESSION.is_initialized(), session_exists);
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
    let before = super::session::digest_model_files(&model, &config).unwrap();
    bytes[512] = 4;
    std::fs::write(&model, &bytes).unwrap();
    let changed = super::session::digest_model_files(&model, &config).unwrap();
    assert_ne!(before, changed);
    std::fs::write(&config, b"config-b").unwrap();
    assert_ne!(
        changed,
        super::session::digest_model_files(&model, &config).unwrap()
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A literal sequence verifies batch counts for long material, mixed hits, the last partial chunk
/// and the cache write-back contract.
#[test]
fn bounded_chunks_cover_all_samples_and_never_collect_an_unbounded_batch() {
    let calls = std::cell::RefCell::new(Vec::new());
    let saved = std::cell::RefCell::new(Vec::new());
    let out = super::chunking::assemble_bounded_chunks(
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
    let err = super::chunking::assemble_bounded_chunks(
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
    let out = super::chunking::assemble_bounded_chunks(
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
/// Overlap assembly must not produce level ripple on steady input: every chunk returns the same
/// constant, so with complementary windows normalized by the weight sum the output equals it
/// sample for sample. Any unnormalized equal-power window lifts the overlap by `cos+sin` in
/// `[1, sqrt 2]`, the "level bump every 6 s".
#[test]
fn overlapping_chunks_reconstruct_a_constant_without_level_bump() {
    let (frames, hop, chunk, overlap) = (64usize, 4usize, 16usize, 8usize);
    let out = super::chunking::assemble_bounded_chunks(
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

/// `overlap_frames == 0` must equal the old direct-overwrite concatenation sample for sample
/// (the premise of fallback and A/B: no overlap = pre-fix behavior).
#[test]
fn zero_overlap_matches_the_legacy_direct_splice() {
    let (frames, hop, chunk) = (19usize, 2usize, 3usize);
    let out = super::chunking::assemble_bounded_chunks(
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

/// An overlap beyond the chunk length must converge to a pure cross-fade, with no endless loop or
/// holes.
#[test]
fn oversized_overlap_terminates_and_covers_every_sample() {
    let (frames, hop, chunk) = (40usize, 2usize, 4usize);
    // overlap > chunk: clamped to chunk-1 internally, or step becomes 0 -> endless loop
    let out = super::chunking::assemble_bounded_chunks(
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

/// The real model beyond the old 30 s limit: tail chunk, 48k seconds domain, warm hits and seams
/// are verified; HNSEP is not chunked.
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
    // Cache values go through Arc (same type as production ChunkCacheEntry): a hit only clones
    // the refcount.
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
    assert!(chunks.len() > super::chunking::CHUNK_BATCH_MAX);
    // Chunks advance by `step = chunk - overlap` (neighbors overlap, no longer end to end).
    let step = super::chunking::chunk_max_frames()
        - super::chunking::chunk_overlap_frames().min(super::chunking::chunk_max_frames() - 1);
    for (index, (start, end, c0, c1)) in chunks.iter().copied().enumerate() {
        assert!(end - start <= super::chunking::chunk_max_frames());
        if index > 0 {
            assert_eq!(start, chunks[index - 1].0 + step);
        }
        assert!((c0 - (3. + start as f64 * 512. / 44100.)).abs() < 1e-10);
        assert!((c1 - (3. + end as f64 * 512. / 44100.)).abs() < 1e-10);
    }
    assert!(
        chunks.last().unwrap().1 - chunks.last().unwrap().0 < super::chunking::chunk_max_frames()
    );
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
    // The seam is at the next chunk's start (= previous start + step), not the previous end;
    // with overlap the two differ.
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
            chunks.len(),super::chunking::CHUNK_BATCH_MAX,chunks.last().unwrap().1-chunks.last().unwrap().0);
}

// -- gender / formant shift (PitchAdjustableMelSpectrogram port) --

/// Test config, same as resources/models/nsf_hifigan/config.json.
fn test_cfg() -> super::config::NsfHifiganConfig {
    super::config::NsfHifiganConfig {
        sampling_rate: 44_100,
        num_mels: 128,
        hop_size: 512,
        n_fft: 2048,
        win_size: 2048,
        fmin: 40.0,
        fmax: 16_000.0,
    }
}

fn test_basis(cfg: &super::config::NsfHifiganConfig) -> ndarray::Array2<f32> {
    super::dsp::mel_filterbank_slaney(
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

/// Index of the strongest-energy bin of a mel spectrum ([n_mels, frames], row-major) at a frame.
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

/// Core behavior: a positive keyShift must move the spectral peak to a higher mel bin, a
/// negative one to a lower bin. The success criterion of the whole gender port:
/// `formant_shift_sign_is_positive_up` verifies only cents -> keyShift; this verifies that the
/// spectrum really moved.
#[test]
fn shifted_mel_moves_spectral_peak() {
    let cfg = test_cfg();
    let basis = test_basis(&cfg);
    let n = 44_100; // 1 second
    let audio = sine(n, 1000.0, 44_100.0);
    let frames = super::mel_frame_count(n, cfg.hop_size);
    let mid = frames / 2;

    let run = |key_shift: f32| -> usize {
        let mut plans = std::collections::HashMap::new();
        let shifts = vec![super::quantize_key_shift(key_shift); frames];
        let mel =
            super::mel::compute_shifted_mel(&audio, &shifts, &cfg, &basis, &mut plans).unwrap();
        peak_bin(&mel, cfg.num_mels, mid)
    };

    let base = run(0.0);
    let up = run(12.0); // +1 octave
    let down = run(-12.0);

    assert!(
        up > base,
        "+12 semitones must move the peak UP: base bin {base}, up bin {up}"
    );
    assert!(
        down < base,
        "-12 semitones must move the peak DOWN: base bin {base}, down bin {down}"
    );
    // Only a magnitude lower bound is asserted, not tied to a specific mel scale implementation.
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

/// At keyShift = 0 the per-frame path must equal the existing fast path sample for sample;
/// existing projects use `mel_from_audio_fast`, and a mismatch would change every old project's
/// render on upgrade and disagree with old disk-cache results.
#[test]
fn zero_shift_matches_fast_path() {
    let cfg = test_cfg();
    let basis = test_basis(&cfg);
    let n = 8192;
    let audio = sine(n, 440.0, 44_100.0);
    let frames = super::mel_frame_count(n, cfg.hop_size);

    let mut plans = std::collections::HashMap::new();
    let shifts = vec![0.0f32; frames];
    let shifted =
        super::mel::compute_shifted_mel(&audio, &shifts, &cfg, &basis, &mut plans).unwrap();

    // Hand-written equivalent of the fast path (no ORT session needed).
    let pad_left = ((cfg.win_size as isize - cfg.hop_size as isize) / 2).max(0) as usize;
    let pad_right = ((cfg.win_size as isize - cfg.hop_size as isize + 1) / 2).max(0) as usize;
    let mut padded = Vec::with_capacity(pad_left + n + pad_right);
    for i in -(pad_left as isize)..0 {
        padded.push(audio[super::dsp::reflect_index(i, n)]);
    }
    padded.extend_from_slice(&audio);
    for i in n..(n + pad_right) {
        padded.push(audio[super::dsp::reflect_index(i as isize, n)]);
    }

    let window = super::dsp::hann_window(cfg.win_size);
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
            expected[m * frames + frame] = super::dsp::dynamic_range_compression_ln(sum);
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

/// End to end: with a non-zero keyShift the mel frame count must equal the fast path's.
/// `mel_from_audio_shifted` relies on "frame count independent of keyShift"; otherwise mel and f0
/// misalign (output speed change/silence). Compares both paths with the real config.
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
                super::mel::compute_shifted_mel(&audio, &shifts, &cfg, &basis, &mut plans).unwrap();
            assert_eq!(
                mel.len(),
                cfg.num_mels * want,
                "frames drifted at n={n}, keyShift={key_shift}"
            );
        }
    }
}

/// The window length must equal the FFT length: the premise of keyShift-independent frame count.
#[test]
fn shift_plan_window_equals_fft_length() {
    for step in -48i32..=48 {
        let k = step as f32 * KEY_SHIFT_QUANTUM_SEMITONES;
        let n_fft = shift_n_fft(k, 2048, 2048);
        let plan = super::mel::ShiftPlan::new(k, n_fft, 2048, 512).unwrap();
        assert_eq!(
            plan.window.len(),
            plan.n_fft,
            "window len must equal n_fft at keyShift {k}"
        );
        assert_eq!(plan.frame_buf.len(), plan.n_fft);
    }
}

/// A shifts length that does not match the frame count must error, not silently give a
/// misaligned mel.
#[test]
fn shifted_mel_rejects_wrong_shift_count() {
    let cfg = test_cfg();
    let basis = test_basis(&cfg);
    let audio = sine(8192, 440.0, 44_100.0);
    let mut plans = std::collections::HashMap::new();
    let wrong = vec![0.0f32; 3];
    assert!(super::mel::compute_shifted_mel(&audio, &wrong, &cfg, &basis, &mut plans).is_err());
}

/// keyShift quantization must land on finite steps with a bounded step count; an exploding
/// count means quantization failed (a continuous curve would rebuild an FFT plan per frame).
#[test]
fn key_shift_quantization_buckets_are_bounded() {
    // +/-12 semitones with step 1/4 -> 97 steps
    let expected = (24.0 / KEY_SHIFT_QUANTUM_SEMITONES) as usize + 1;
    assert_eq!(expected, 97);

    let mut nffts = std::collections::HashSet::new();
    // Sweep the whole range with a step far below the quantum, simulating a continuous curve.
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

/// Non-finite input must converge to 0 and never produce a NaN step.
#[test]
fn key_shift_quantization_handles_non_finite() {
    assert_eq!(quantize_key_shift(f32::NAN), 0.0);
    assert_eq!(quantize_key_shift(f32::INFINITY), 0.0);
    assert_eq!(quantize_key_shift(f32::NEG_INFINITY), 0.0);
}

/// `shift_n_fft` is always >= 4 (rustfft usability floor) and monotonic in keyShift.
#[test]
fn shift_n_fft_is_safe_and_monotonic() {
    assert_eq!(shift_n_fft(0.0, 2048, 2048), 2048);
    assert!(shift_n_fft(-12.0, 2048, 2048) >= 4);
    assert!(shift_n_fft(12.0, 2048, 2048) >= 4);
    // Extreme values must not panic or collapse to zero.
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

/// The frame count must be independent of keyShift: only with window == FFT length is
/// `frames = 1 + (n - hop) / hop` independent of `factor`; otherwise mel and f0 misalign.
#[test]
fn mel_frame_count_is_shift_invariant() {
    for &n in &[0usize, 100, 512, 513, 4096, 44_100] {
        let base = mel_frame_count(n, 512);
        for step in -48i32..=48 {
            let k = step as f32 * KEY_SHIFT_QUANTUM_SEMITONES;
            let nfft = shift_n_fft(k, 2048, 2048);
            // With window == FFT length, padded = n + nfft - hop,
            // frames = 1 + (padded - nfft) / hop = 1 + (n - hop) / hop
            let frames = if n < 512 { 1 } else { 1 + (n - 512) / 512 };
            assert_eq!(
                frames, base,
                "frame count changed for n={n}, keyShift={k}, nfft={nfft}"
            );
        }
    }
}

/// Sign contract: positive cents -> positive keyShift -> formant moves up. Easy to get
/// backwards (OpenUtau's `gender` has the opposite sign of `formant_shift_cents`): the mel
/// basis is built at the original n_fft, content at f is read as `f * 2^(k/12)`, so k>0 moves up.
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

/// Out-of-range / non-finite curve values must be pulled back to a legal step at the conversion
/// entry: project files are external input, and 1e9 cents would degrade the analysis window to
/// n_fft=4 and silently give garbage mel; clamped to +/-1200 it yields the maximum legal shift.
#[test]
fn formant_shifts_clamp_out_of_range_curve_values() {
    let curve_up = |_: f64| -> f32 { 1.0e9 };
    let shifts = formant_shifts_for_frames(&curve_up, 0.0, 0.01, 4);
    assert!(shifts.iter().all(|&s| (s - 12.0).abs() < 1e-4));

    let curve_down = |_: f64| -> f32 { -1.0e9 };
    let shifts = formant_shifts_for_frames(&curve_down, 0.0, 0.01, 4);
    assert!(shifts.iter().all(|&s| (s + 12.0).abs() < 1e-4));

    // Non-finite values become zero (existing quantize_key_shift semantics), never an extreme step.
    let curve_nan = |_: f64| -> f32 { f32::NAN };
    let shifts = formant_shifts_for_frames(&curve_nan, 0.0, 0.01, 4);
    assert!(shifts.iter().all(|&s| s == 0.0));
}

/// The curve is sampled by absolute time and quantization applies.
#[test]
fn formant_shifts_sample_by_absolute_time() {
    // First half +600 cents, second half -600 cents (split at absolute 0.05 s)
    let curve = |t: f64| -> f32 {
        if t < 0.05 {
            600.0
        } else {
            -600.0
        }
    };
    // start_sec = 0, hop = 0.01 s -> frames 0..4 before the split, 5..9 after
    let shifts = formant_shifts_for_frames(&curve, 0.0, 0.01, 10);
    for (i, &s) in shifts.iter().enumerate() {
        let want = if i < 5 { 6.0 } else { -6.0 };
        assert!(
            (s - want).abs() < 1e-4,
            "frame {i}: expected keyShift {want}, got {s}"
        );
    }

    // With a start offset the sampling window shifts accordingly.
    let shifted = formant_shifts_for_frames(&curve, 0.05, 0.01, 4);
    for s in shifted {
        assert!(
            (s + 6.0).abs() < 1e-4,
            "expected -6 after start offset, got {s}"
        );
    }
}

/// mel stretch alignment tail: before zero padding the content end falls smoothly to ~0 and the
/// padding starts at ~0, with no single-frame hard cut (root cause of the HiFiGAN Mel Stretch
/// tail click).
#[test]
fn align_pads_short_output_with_smooth_tail() {
    let mut out = vec![1.0f32; 100];
    // Content 100 -> target 250, ramp 50: the tail falls smoothly from 1 to ~0.02, then zeros.
    smooth_tail_then_align(&mut out, 250, 50);
    assert_eq!(out.len(), 250);
    // The first half stays unchanged.
    assert_eq!(out[0], 1.0);
    assert_eq!(out[49], 1.0);
    // The ramp is strictly decreasing.
    for i in 50..99 {
        assert!(
            out[i] > out[i + 1],
            "tail must be strictly decreasing at {i}: {} vs {}",
            out[i],
            out[i + 1]
        );
    }
    // The last frame (ramp end) and the padding start are both ~0.
    assert!(out[99].abs() < 0.03, "last content frame: {}", out[99]);
    assert_eq!(out[100], 0.0);
    assert_eq!(out[249], 0.0);
}

#[test]
fn align_truncates_long_output_on_smooth_tail() {
    let mut out = vec![1.0f32; 300];
    // Content 300 -> target 200, ramp 50: the cut lands at the ramp end (~0), i.e. the output
    // boundary, consistent with the cut point of later pad/truncate in the assembly layer.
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
    // A too small ramp (or unreasonable input) must not panic or break the length.
    let mut out = vec![1.0f32; 4];
    smooth_tail_then_align(&mut out, 2, 0);
    assert_eq!(out.len(), 2);
    let mut out2 = vec![1.0f32; 2];
    smooth_tail_then_align(&mut out2, 6, 4);
    assert_eq!(out2.len(), 6);
}

// -- chunk parameters (and the edit-latency contract) --

/// The default chunk size must stay in the measured sweet spot: it decides both cold-render
/// throughput and re-render volume after an edit, and the output changes with it
/// (`RENDER_PIPELINE_VERSION` must be bumped). Measured numbers are in the docs page
/// (nsf_hifigan_onnx.md); the default must be in [256, 1024] and never return to 4096.
#[test]
fn default_chunk_frames_stay_in_the_measured_sweet_spot() {
    let d = super::chunking::CHUNK_MAX_FRAMES_DEFAULT;
    assert!(
        (256..=1024).contains(&d),
        "default chunk {d} frames is outside the measured sweet spot [256, 1024]"
    );
    // 47.6 s per chunk (4096 frames) leaves a 60 s clip with 2 chunks, and a small edit re-infers
    // nearly everything.
    assert!(
        d < 4096,
        "must not regress to the 4096-frame (47.6s) chunking that caused long edit waits"
    );
    // Duration per chunk (hop=512, sr=44100)
    let secs = d as f64 * 512.0 / 44_100.0;
    assert!(
        (2.0..=12.0).contains(&secs),
        "chunk duration {secs:.2}s should stay in a sane range"
    );
}

/// The vocoder smoke-test probe length must equal the production inference length. The two
/// numbers live in two modules and drifted before: when chunking dropped from 4096 to 512 frames
/// (v6) the probe stayed at 4096, so the smoke test asked the GPU for 47.6 s at once (8x any
/// production run); on an Intel UHD (device_id=1) it did not return within 10 s, was judged a
/// first-inference hang and disabled DirectML process-wide. The probe only needs to prove the EP
/// runs a production-shaped inference.
#[test]
fn vocoder_smoke_probe_matches_the_render_chunk() {
    assert_eq!(
        crate::vocoder_ort_session::smoke_test::VOCODER_SMOKE_FRAMES,
        super::chunking::CHUNK_MAX_FRAMES_DEFAULT,
        "the vocoder smoke probe must be exactly one production chunk",
    );
}

// -- sample-rate domain of chunk time windows (a real bug from unit confusion) --

/// A chunk's time window must be converted through seconds to the output rate, never by treating
/// model-domain sample counts as output-domain frame numbers. Past bug: callers computed the hash
/// window as `seg_start + mel_start * 512` (output-rate frames + model-rate samples), equal only
/// at 44100 and about 8% off at 48000, leaving each chunk's tail outside its own hash window and
/// hitting stale audio after an edit.
#[test]
fn chunk_time_span_uses_model_domain_then_converts_through_seconds() {
    let model_sr = 44_100.0f64;
    let hop = 512usize;
    let hop_sec = hop as f64 / model_sr;

    // Absolute time window of mel frames [512, 1024)
    let (lo, hi) = super::chunking::chunk_time_span(0.0, hop_sec, 512, 1024);
    assert!((lo - 512.0 * hop_sec).abs() < 1e-12, "lo={lo}");
    assert!((hi - 1024.0 * hop_sec).abs() < 1e-12, "hi={hi}");

    // At 48000 output, the correct frame number = seconds x output rate.
    let out_sr = 48_000.0f64;
    let correct = (lo * out_sr) as u64;
    assert_eq!(correct, (512.0 * hop_sec * out_sr) as u64);

    // The wrong approach (model-domain samples as output frames) gives a clearly different value.
    let wrong = (512 * hop) as u64;
    assert_ne!(
        correct, wrong,
        "output-rate frame number must differ from the model-domain sample count"
    );
    // About 8% off (48000/44100 - 1), on the order of one chunk's tail length.
    let rel = (correct as f64 - wrong as f64).abs() / correct as f64;
    assert!(rel > 0.05, "expected a large (>5%) discrepancy, got {rel}");

    // Also holds when start_sec is not 0 (the clip is not at the timeline origin).
    let (lo2, _) = super::chunking::chunk_time_span(3.0, hop_sec, 512, 1024);
    assert!((lo2 - (3.0 + 512.0 * hop_sec)).abs() < 1e-12);
}

// -- NSF-private mel DSP vs `mel_utils` --
//
// NSF-HiFiGAN keeps its own copies of the mel helpers. Reading shows them op-for-op equal to
// `mel_utils` except two documented differences, both pinned below:
//   * `mel_filterbank_slaney` clamps `fmax` to `max(fmin)` here but `max(fmin + 1.0)` in
//     `mel_utils` (only differs when `fmax < fmin + 1`, never for a real config);
//   * `linear_resample_mono` holds the last input sample past the end, `mel_utils` extrapolates.
// Until the tail behavior is reconciled, NSF must not switch to `mel_utils` (it would change the
// rendered tail of every non-44.1k clip).

fn lcg_noise(n: usize, seed: u64) -> Vec<f32> {
    let mut x = seed;
    (0..n)
        .map(|_| {
            x = x
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((x >> 40) as f32 / (1u64 << 24) as f32) * 2.0 - 1.0
        })
        .collect()
}

fn chirp(n: usize, f0: f64, f1: f64, sr: f64) -> Vec<f32> {
    let dur = n as f64 / sr;
    (0..n)
        .map(|i| {
            let t = i as f64 / sr;
            let phase = 2.0 * std::f64::consts::PI * (f0 * t + (f1 - f0) * t * t / (2.0 * dur));
            phase.sin() as f32
        })
        .collect()
}

fn parity_cfgs() -> Vec<super::config::NsfHifiganConfig> {
    let make =
        |sampling_rate, num_mels, hop_size, n_fft, fmin, fmax| super::config::NsfHifiganConfig {
            sampling_rate,
            num_mels,
            hop_size,
            n_fft,
            win_size: n_fft,
            fmin,
            fmax,
        };
    vec![
        make(44_100, 128, 512, 2048, 40.0, 16_000.0),
        make(22_050, 80, 256, 1024, 0.0, 8_000.0),
        make(48_000, 128, 480, 2048, 20.0, 20_000.0),
    ]
}

fn max_abs_diff(a: &[f32], b: &[f32]) -> f32 {
    assert_eq!(a.len(), b.len());
    a.iter()
        .zip(b)
        .fold(0.0f32, |acc, (x, y)| acc.max((x - y).abs()))
}

/// Log-mel built only from `mel_utils` helpers (+ the shared log floor and `rustfft`), with the
/// same op order as the NSF zero-shift path.
fn mel_via_mel_utils(audio: &[f32], cfg: &super::config::NsfHifiganConfig) -> Vec<f32> {
    use crate::mel_utils;
    let (hop, win) = (cfg.hop_size, cfg.win_size);
    let padded = mel_utils::reflect_pad(audio, (win - hop) / 2, (win - hop).div_ceil(2));
    let window = crate::util::numeric::hann_window(win);
    let basis = mel_utils::mel_filterbank_slaney(
        cfg.sampling_rate,
        cfg.n_fft,
        cfg.num_mels,
        cfg.fmin,
        cfg.fmax,
    );
    let n_freqs = cfg.n_fft / 2 + 1;
    let frames = 1 + (padded.len() - win) / hop;
    let fft = rustfft::FftPlanner::<f32>::new().plan_fft_forward(cfg.n_fft);
    let mut mag = ndarray::Array2::<f32>::zeros((n_freqs, frames));
    for frame in 0..frames {
        let mut buf = vec![num_complex::Complex32::new(0.0, 0.0); cfg.n_fft];
        for i in 0..win {
            buf[i] = num_complex::Complex32::new(padded[frame * hop + i] * window[i], 0.0);
        }
        fft.process(&mut buf);
        for k in 0..n_freqs {
            let c = buf[k];
            mag[[k, frame]] = (c.re * c.re + c.im * c.im).sqrt();
        }
    }
    basis
        .dot(&mag)
        .into_iter()
        .map(|x| x.max(1e-9).ln())
        .collect()
}

/// Mel filterbank, Hann window and reflect padding are identical to `mel_utils` for every real
/// config shape (fmax well above fmin).
#[test]
fn nsf_mel_building_blocks_match_mel_utils() {
    use crate::mel_utils;
    for cfg in parity_cfgs() {
        let ours = super::dsp::mel_filterbank_slaney(
            cfg.sampling_rate,
            cfg.n_fft,
            cfg.num_mels,
            cfg.fmin,
            cfg.fmax,
        );
        let theirs = mel_utils::mel_filterbank_slaney(
            cfg.sampling_rate,
            cfg.n_fft,
            cfg.num_mels,
            cfg.fmin,
            cfg.fmax,
        );
        assert_eq!(ours.dim(), theirs.dim());
        let diff = max_abs_diff(ours.as_slice().unwrap(), theirs.as_slice().unwrap());
        assert!(
            diff <= 1e-6,
            "filterbank diff {diff} for sr {}",
            cfg.sampling_rate
        );
    }
    for len in [0usize, 1, 2, 3, 512, 1000, 2048] {
        assert_eq!(
            super::dsp::hann_window(len),
            crate::util::numeric::hann_window(len),
            "hann len {len}"
        );
    }
    for len in [0usize, 1, 2, 3, 7, 100] {
        for i in -250isize..250 {
            assert_eq!(
                super::dsp::reflect_index(i, len),
                mel_utils::reflect_index(i, len),
                "reflect_index({i}, {len})"
            );
        }
    }
    let y = lcg_noise(50, 7);
    for (left, right) in [(0usize, 0usize), (768, 768), (3, 120), (120, 3)] {
        let mut ours = Vec::new();
        super::dsp::reflect_pad_into(&y, left, right, &mut ours);
        assert_eq!(
            ours,
            mel_utils::reflect_pad(&y, left, right),
            "pad {left}/{right}"
        );
    }
    let mut empty = Vec::new();
    super::dsp::reflect_pad_into(&[], 4, 5, &mut empty);
    assert_eq!(empty, mel_utils::reflect_pad(&[], 4, 5));
}

/// End to end: the NSF zero-shift mel equals a mel assembled purely from `mel_utils` pieces,
/// for several signals and three sample rates.
#[test]
fn nsf_mel_matches_mel_utils_pipeline() {
    for cfg in parity_cfgs() {
        let sr = cfg.sampling_rate as f64;
        let n = 6000;
        let signals: Vec<(&str, Vec<f32>)> = vec![
            ("sine", sine(n, 1000.0, sr)),
            ("chirp", chirp(n, 100.0, sr * 0.4, sr)),
            ("noise", lcg_noise(n, 0x5eed)),
            ("silence", vec![0.0; n]),
        ];
        let basis = test_basis(&cfg);
        for (name, audio) in signals {
            let frames = mel_frame_count(n, cfg.hop_size);
            let shifts = vec![0.0f32; frames];
            let mut plans = std::collections::HashMap::new();
            let ours =
                super::mel::compute_shifted_mel(&audio, &shifts, &cfg, &basis, &mut plans).unwrap();
            let reference = mel_via_mel_utils(&audio, &cfg);
            let diff = max_abs_diff(&ours, &reference);
            assert!(
                diff <= 1e-6,
                "{name} @ {} Hz: mel differs from the mel_utils pipeline by {diff}",
                cfg.sampling_rate
            );
            if name == "sine" {
                let (lo, hi) = ours
                    .iter()
                    .fold((f32::MAX, f32::MIN), |(lo, hi), &v| (lo.min(v), hi.max(v)));
                assert!(hi - lo > 1.0, "sine mel must not be flat");
            }
        }
    }
}

/// Away from the end of the input NSF and `mel_utils` resample identically; the allocating and
/// the `_into` NSF variants agree exactly.
#[test]
fn nsf_resampling_matches_mel_utils_inside_the_signal() {
    for (in_rate, out_rate) in [
        (44_100u32, 48_000u32),
        (48_000, 44_100),
        (44_100, 22_050),
        (22_050, 44_100),
    ] {
        let input = sine(3000, 440.0, in_rate as f64);
        let ours = super::dsp::linear_resample_mono(&input, in_rate, out_rate);
        let theirs = crate::mel_utils::linear_resample_mono(&input, in_rate, out_rate);
        assert_eq!(ours.len(), theirs.len());
        let ratio = out_rate as f64 / in_rate as f64;
        let last = (input.len() - 1) as f64;
        let inside = (0..ours.len())
            .take_while(|&i| i as f64 / ratio <= last)
            .count();
        assert!(inside > ours.len() - 4);
        let diff = max_abs_diff(&ours[..inside], &theirs[..inside]);
        assert!(diff <= 1e-6, "{in_rate}->{out_rate}: interior diff {diff}");

        let mut into = Vec::new();
        super::dsp::linear_resample_mono_into(&input, in_rate, out_rate, &mut into);
        assert_eq!(into, ours);
    }
}

/// Pins the tail difference: when rounding makes the last output sample map past the final input
/// sample, NSF holds the last value while `mel_utils` extrapolates the final segment.
#[test]
fn nsf_resampling_holds_the_tail_where_mel_utils_extrapolates() {
    let ramp: Vec<f32> = (0..100).map(|i| i as f32).collect();
    let ours = super::dsp::linear_resample_mono(&ramp, 44_100, 48_000);
    let theirs = crate::mel_utils::linear_resample_mono(&ramp, 44_100, 48_000);
    assert_eq!(ours.len(), 109);
    assert_eq!(*ours.last().unwrap(), 99.0);
    assert!(
        *theirs.last().unwrap() > 99.1,
        "mel_utils tail {}",
        theirs.last().unwrap()
    );
}

/// 1024 frames at hop 512 and 44.1 kHz are 11.89 s; 1.189 s of inference is RTF 0.1, not 10.
#[test]
fn benchmark_rtf_is_processing_time_over_audio_duration() {
    let audio_sec = 1024.0 * 512.0 / 44_100.0;
    let rtf = super::benchmark::real_time_factor(1_189.0, audio_sec);
    assert!((rtf - 0.1).abs() < 1e-3, "{rtf}");
}
