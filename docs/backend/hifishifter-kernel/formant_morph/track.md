# formant_morph/track.rs

Source: `backend/hifishifter-kernel/src/formant_morph/track.rs`

Formant candidate selection and track smoothing.

- `select_f1_f2`: picks F1/F2 candidates from one frame's LPC poles (frequency range,
  bandwidth range, minimum gap, prominence against the spectral envelope). A failed
  selection returns `None`; the caller must pass the frame through unchanged and must never
  fall back to a constant (lesson from the old "fake anchor" route).
- `extract_tracks`: per-frame candidates to continuous tracks (undetected frames are bridged
  with the nearest valid value).
- `smooth_tracks`: 5-frame median filter plus a ±15% per-frame rate limit; removes
  frame-to-frame jumps and octave errors.
- `interpolate_at`: linear interpolation between frames, used by the STFT hop grid.

## Relationship to other modules

`Pole` / `FramePoles` come from `lpc.rs`. The file is shared by `mod.rs` (the DSP main
flow) and `analysis.rs` (source-formant statistics for IPC).

## Maintenance notes

- Prominence uses the dB difference of the spectral envelope |E(f)| = 1/|A(f)|, evaluated
  directly with Horner's rule (no FFT needed). A uses the analysis convention a[0]=1
  (coefficients are `FrameLpc.coeffs`).
- All thresholds are constants in this file so tuning does not scatter.
