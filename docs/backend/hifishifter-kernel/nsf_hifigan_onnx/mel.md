# nsf_hifigan_onnx/mel.rs

Source: `backend/hifishifter-kernel/src/nsf_hifigan_onnx/mel.rs`

Mel analysis: per-frame keyShift STFT plans, formant shift curve and mel extraction.

## `ShiftPlan`

The window length always equals the FFT length (`win_size_new == n_fft_new`), the contract of
OpenUtau `PitchAdjustableMelSpectrogram` (both come from `round(2048 * factor)`). The equality
also makes the frame count independent of keyShift: `padded_len = n + win_new - hop` and
`frames = 1 + (padded_len - nfft_new) / hop = 1 + (n - hop) / hop`, where `factor` cancels when
`win_new == nfft_new`. If the two differed the frame count would vary with the curve and the mel
and f0 time axes could not be aligned.

## `quantize_key_shift`

Quantization is needed because a continuous curve would produce a different `n_fft` per frame
and rebuild FFT plans per frame. It bounds the plan count to a constant (the step count) and is
done in the keyShift domain rather than the `n_fft` domain, so one step always maps to the same
`n_fft`.

## Relationship to `mel_utils`

`dsp.rs` keeps NSF's own copies of the mel helpers instead of using `crate::mel_utils`. They are
op-for-op identical for every real config (Hann window, reflect index/pad, Slaney scale and
filterbank, log floor), and `nsf_mel_matches_mel_utils_pipeline` guards the whole zero-shift mel
against a pipeline built from `mel_utils` pieces (max abs diff <= 1e-6, three sample rates, sine /
chirp / noise / silence). Two differences keep the copies from being replaced:

- `linear_resample_mono`: past the last input sample NSF holds the last value, `mel_utils`
  extrapolates the final segment (pinned by `nsf_resampling_holds_the_tail_where_mel_utils_extrapolates`).
  Switching would change the rendered tail of every non-44.1k clip.
- `mel_filterbank_slaney`: NSF clamps `fmax` with `max(fmin)`, `mel_utils` with `max(fmin + 1.0)`;
  they only differ when `fmax < fmin + 1`, which no real config has.
