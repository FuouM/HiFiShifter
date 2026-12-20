use super::*;

/// Frequent UI/snapshot queries must not create an ORT session or an async prewarm thread.
#[test]
fn availability_query_does_not_start_model_prewarm() {
    let started = PREWARM_STARTED.load(Ordering::Acquire);
    let session_exists = SHARED_SESSION.get().is_some();
    for _ in 0..1000 {
        let _ = is_available();
    }
    assert_eq!(PREWARM_STARTED.load(Ordering::Acquire), started);
    assert_eq!(SHARED_SESSION.get().is_some(), session_exists);
}

/// Verbatim copy of `build_mel_from_waveform` from before the fusion refactor: it wrote the whole
/// power spectrum into an `n_freqs x n_frames` matrix and multiplied the filter bank per
/// (mel band, frame) in a second pass. Kept as the behavior baseline: any change to the mel
/// computation must match it bit for bit, or the pitch curve shifts as a whole, a deviation very
/// hard to notice by ear or in the UI.
fn reference_mel_two_pass(waveform: &[f32], in_sr: u32, n_mels: usize) -> (Vec<f32>, usize) {
    let target_sr = env_fcpe_sr();
    let hop = env_fcpe_hop();
    let n_fft = env_fcpe_n_fft();
    let win_size = env_fcpe_win();
    let fmin = env_fcpe_fmin();
    let fmax = env_fcpe_fmax(target_sr);

    let y = crate::mel_utils::linear_resample_mono(waveform, in_sr, target_sr);
    let pad_left = ((win_size as isize - hop as isize) / 2).max(0) as usize;
    let pad_right = ((win_size as isize - hop as isize + 1) / 2).max(0) as usize;
    let y = crate::mel_utils::reflect_pad(&y, pad_left, pad_right);
    if y.len() < win_size {
        return (vec![(1e-9f32).ln(); n_mels], 1);
    }

    let n_frames = 1 + (y.len().saturating_sub(win_size)) / hop;
    let n_freqs = n_fft / 2 + 1;
    let window = crate::mel_utils::hann_window(win_size);
    let fb = crate::mel_utils::mel_filterbank_slaney(target_sr, n_fft, n_mels, fmin, fmax);

    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(n_fft);
    let mut fft_buf = vec![Complex32::new(0.0, 0.0); n_fft];
    let mut spec = vec![0.0f32; n_freqs * n_frames];

    for frame in 0..n_frames {
        let start = frame * hop;
        for i in 0..win_size {
            fft_buf[i] = Complex32::new(y[start + i] * window[i], 0.0);
        }
        for c in &mut fft_buf[win_size..] {
            *c = Complex32::new(0.0, 0.0);
        }
        fft.process(&mut fft_buf);
        for f in 0..n_freqs {
            let c = fft_buf[f];
            spec[f * n_frames + frame] = (c.re * c.re + c.im * c.im).sqrt();
        }
    }

    let mut mel = vec![0.0f32; n_mels * n_frames];
    for m in 0..n_mels {
        for t in 0..n_frames {
            let mut acc = 0.0f32;
            for f in 0..n_freqs {
                acc += fb[[m, f]] * spec[f * n_frames + t];
            }
            mel[m * n_frames + t] = (acc.max(1e-9)).ln();
        }
    }
    (mel, n_frames)
}

fn test_waveform(sr: u32, secs: f32) -> Vec<f32> {
    let n = (sr as f32 * secs) as usize;
    (0..n)
        .map(|i| {
            let t = i as f32 / sr as f32;
            // Two inharmonic components + slow amplitude modulation: covers both a quiet narrow
            // band and the harmonic-rich case that makes several filter-bank bands non-zero at
            // once.
            (0.6 * (2.0 * std::f32::consts::PI * 220.0 * t).sin()
                + 0.3 * (2.0 * std::f32::consts::PI * 1310.0 * t).sin())
                * (0.5 + 0.5 * (2.0 * std::f32::consts::PI * 3.0 * t).sin())
        })
        .collect()
}

#[test]
fn fused_mel_is_bit_identical_to_two_pass() {
    let sr = 44_100u32;
    let waveform = test_waveform(sr, 0.5);
    let n_mels = 128usize;

    let (reference, ref_frames) = reference_mel_two_pass(&waveform, sr, n_mels);
    let (freq_major, fm_frames) = build_mel_from_waveform(&waveform, sr, n_mels, false).unwrap();

    assert_eq!(ref_frames, fm_frames);
    assert_eq!(reference.len(), freq_major.len());
    // The fused version still accumulates each (mel band, frame) in ascending f, matching the
    // two-pass summation order, so bitwise equality is required rather than "approximately equal".
    assert_eq!(
        reference, freq_major,
        "fused mel diverged from the two-pass reference"
    );
    assert!(reference.iter().all(|v| v.is_finite()));
}

#[test]
fn time_major_layout_is_the_same_values_transposed() {
    let sr = 44_100u32;
    let waveform = test_waveform(sr, 0.5);
    let n_mels = 128usize;

    let (reference, frames) = reference_mel_two_pass(&waveform, sr, n_mels);
    let (time_major, tm_frames) = build_mel_from_waveform(&waveform, sr, n_mels, true).unwrap();

    assert_eq!(frames, tm_frames);
    assert_eq!(time_major.len(), frames * n_mels);
    for t in 0..frames {
        for m in 0..n_mels {
            assert_eq!(
                time_major[t * n_mels + m],
                reference[m * frames + t],
                "time-major value mismatch at (t={t}, m={m})"
            );
        }
    }
}

/// Input shorter than one FFT window takes the early-exit branch; both layouts must still be
/// `n_mels` long.
#[test]
fn too_short_input_returns_single_frame() {
    let sr = 44_100u32;
    let waveform = vec![0.1f32; 16];
    let (mel, frames) = build_mel_from_waveform(&waveform, sr, 128, true).unwrap();
    assert_eq!(frames, 1);
    assert_eq!(mel.len(), 128);
}
