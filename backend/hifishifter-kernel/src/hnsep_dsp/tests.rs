use super::*;

const N_FFT: usize = 2048;
const HOP: usize = 512;

/// Builds a complex mask with layout `[1, 2, bins, frames]`. The identity mask must be
/// `(re=1, im=0)`.
fn complex_mask(bins: usize, frames: usize, re: f32, im: f32) -> Vec<f32> {
    let mut m = vec![0.0f32; 2 * bins * frames];
    for k in 0..bins * frames {
        m[k] = re;
        m[bins * frames + k] = im;
    }
    m
}

/// The identity mask must restore the original signal sample for sample. If any of the four
/// stages is misaligned, the round trip shows a deviation or an overall scaling.
#[test]
fn identity_mask_reconstructs_the_signal() {
    let window = periodic_hann(N_FFT);
    // Mixed sines, avoiding the DC/Nyquist edges
    let n = 20_000;
    let x: Vec<f32> = (0..n)
        .map(|i| {
            let t = i as f64 / 44_100.0;
            (0.3 * (2.0 * std::f64::consts::PI * 440.0 * t).sin()
                + 0.2 * (2.0 * std::f64::consts::PI * 1330.0 * t).sin()) as f32
        })
        .collect();

    let sep = stft_mask_input(&x, N_FFT, HOP, &window).unwrap();
    let mask = complex_mask(sep.bins, sep.frames, 1.0, 0.0);
    let y = istft_with_mask(&sep, &mask, N_FFT, HOP, &window).unwrap();

    assert_eq!(y.len(), x.len());
    let max_err = x
        .iter()
        .zip(y.iter())
        .map(|(a, b)| (a - b).abs())
        .fold(0.0f32, f32::max);
    assert!(
        max_err < 1e-4,
        "identity mask must reconstruct the signal, max err {max_err}"
    );
}

/// A zero mask must produce silence (no residue of the original signal).
#[test]
fn zero_mask_produces_silence() {
    let window = periodic_hann(N_FFT);
    let x: Vec<f32> = (0..8192).map(|i| (i as f32 * 0.01).sin()).collect();
    let sep = stft_mask_input(&x, N_FFT, HOP, &window).unwrap();
    let mask = complex_mask(sep.bins, sep.frames, 0.0, 0.0);
    let y = istft_with_mask(&sep, &mask, N_FFT, HOP, &window).unwrap();
    assert!(
        y.iter().all(|v| v.abs() < 1e-6),
        "zero mask must silence the output"
    );
}

/// The frame count must be a multiple of `SEGMENT_FRAMES` (a hard network requirement).
#[test]
fn frames_are_a_multiple_of_segment_frames() {
    for &n in &[0usize, 1, 100, 512, 2048, 8192, 44_100, 100_000] {
        let (frames, _left, length) = align_frames(n, HOP);
        assert_eq!(
            frames % SEGMENT_FRAMES,
            0,
            "n={n} gave {frames} frames (length={length}), not a multiple of {SEGMENT_FRAMES}"
        );
    }
}

/// Centered padding must align to a multiple of hop and be long enough to hold all frames.
#[test]
fn padding_is_hop_aligned_and_covers_all_frames() {
    for &n in &[0usize, 1, 512, 8192, 44_100] {
        let (frames, left, length) = align_frames(n, HOP);
        assert_eq!(left % HOP, 0, "left padding must be hop-aligned (n={n})");
        assert!(length >= n, "padded length must cover the signal (n={n})");
        // The right end of the last frame must not pass the padded buffer
        assert!(
            (frames - 1) * HOP + N_FFT <= length + N_FFT,
            "last frame overruns the buffer (n={n})"
        );
    }
}

/// Degenerate input must not panic: very short, empty, and less than one frame.
#[test]
fn degenerate_inputs_are_safe() {
    let window = periodic_hann(N_FFT);
    for &n in &[0usize, 1, 2, 511, 512] {
        let x = vec![0.1f32; n];
        let r = separate(&x, N_FFT, HOP, &window, |inp| Ok(vec![1.0f32; inp.len()]));
        let y = r.unwrap();
        assert_eq!(y.len(), n, "length must be preserved for n={n}");
        assert!(y.iter().all(|v| v.is_finite()));
    }
}

/// Invalid parameters must error rather than silently produce misaligned audio.
#[test]
fn invalid_params_are_rejected() {
    let window = periodic_hann(N_FFT);
    let x = vec![0.1f32; 4096];
    // Window length mismatch
    assert!(stft_mask_input(&x, N_FFT, HOP, &window[..100]).is_err());
    // hop = 0
    assert!(stft_mask_input(&x, N_FFT, 0, &window).is_err());
    // n_fft = 0
    assert!(stft_mask_input(&x, 0, HOP, &[]).is_err());
    // Not a power of 2
    assert!(stft_mask_input(&x, 1000, HOP, &vec![1.0; 1000]).is_err());

    // Mask shape mismatch
    let sep = stft_mask_input(&x, N_FFT, HOP, &window).unwrap();
    assert!(istft_with_mask(&sep, &[1.0f32; 10], N_FFT, HOP, &window).is_err());
}

/// When the mask only affects magnitude, the output must stay in a sane range (no clipping blasts).
#[test]
fn half_gain_mask_halves_the_amplitude() {
    let window = periodic_hann(N_FFT);
    let n = 16_384;
    let x: Vec<f32> = (0..n)
        .map(|i| (2.0 * std::f64::consts::PI * 440.0 * i as f64 / 44_100.0).sin() as f32 * 0.5)
        .collect();
    let sep = stft_mask_input(&x, N_FFT, HOP, &window).unwrap();
    let mask = complex_mask(sep.bins, sep.frames, 0.5, 0.0);
    let y = istft_with_mask(&sep, &mask, N_FFT, HOP, &window).unwrap();

    let rms =
        |s: &[f32]| (s.iter().map(|&v| (v as f64).powi(2)).sum::<f64>() / s.len() as f64).sqrt();
    let ratio = rms(&y) / rms(&x);
    assert!(
        (ratio - 0.5).abs() < 0.02,
        "0.5 mask should halve amplitude, got ratio {ratio}"
    );
}

/// A constant mask runs the full `separate` path, checking the closure wiring.
#[test]
fn separate_with_constant_mask_matches_direct_call() {
    let window = periodic_hann(N_FFT);
    let n = 8192;
    let x: Vec<f32> = (0..n).map(|i| ((i as f32) * 0.02).sin() * 0.4).collect();
    let y = separate(&x, N_FFT, HOP, &window, |inp| {
        assert_eq!(inp.len() % 2, 0);
        // The input layout is [1,2,bins,frames] flattened ⇒ half real, half imaginary
        let half = inp.len() / 2;
        let mut m = vec![0.0f32; inp.len()];
        for k in 0..half {
            m[k] = 0.25;
        }
        Ok(m)
    })
    .unwrap();
    assert_eq!(y.len(), n);

    let sep = stft_mask_input(&x, N_FFT, HOP, &window).unwrap();
    let direct = istft_with_mask(
        &sep,
        &complex_mask(sep.bins, sep.frames, 0.25, 0.0),
        N_FFT,
        HOP,
        &window,
    )
    .unwrap();
    assert_eq!(y, direct);
}
