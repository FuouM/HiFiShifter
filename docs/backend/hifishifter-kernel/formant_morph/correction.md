# correction.rs

Source: `backend/hifishifter-kernel/src/formant_morph/correction.rs`

Construction and protection logic of the formant correction filter.

## Contents

- `moved_pole_freq`: pole shift formula `f' = f + (target - f) * strength`.
- `h_ratio_db`: builds the STFT-domain magnitude ratio `H(k)` (dB, limited to +-24) from the
  original/target LPC coefficients. `Y(k) = X(k) * 10^(H * gate / 20)` keeps the original phase
  completely, which is the core of "move only the formants, leave the timbre identity alone".
- `VoicingGate`: temporal smoothing of the voicing weight (attack 30 ms / release 80 ms), replacing
  the per-frame jumping confidence of the old route (the root cause of jitter / a gating feel).
- `match_frame_energy`: per-frame RMS alignment (clamp 0.5-2.0) against loudness drift.
- `soft_limit`: peak protection + soft-knee limiting (tanh), replacing the hard clamp at 0.99 at
  the end.

## Relation to other modules

Called frame by frame by the STFT orchestration in `formant_morph/mod.rs`. The coefficient
convention is the same as `lpc.rs`: `a[1..=p]` (`A(z) = 1 + sum a_k * z^-k`).

## Maintenance

The limiting of H and the temporal smoothing of the gate are the last line of defense against
"moved too far / jitter" and must not be removed. `all_pole_mag_db` reuses the implementation in
`track.rs` (single source of truth).

## `h_ratio_db`

1. Bin `k` is real frequency `f = k * stft_sr / fft_size`. The LPC coefficients were fitted in the
   **analysis domain** (rate `model_rate`), so evaluation must use `w = 2*pi*f / model_rate`.
   Normalizing by the STFT rate maps the poles to `(stft_sr / model_rate)` times their frequency
   (the direct bug that once made it "cannot move").
2. `H_db = 20 * log10(|A_orig| / |A_target|)`, clamped to `+-H_LIMIT_DB`.
3. The LPC model is trustworthy only below `model_rate / 2`: above it, H decays to 0 dB with a
   cosine (transition band `MODEL_FADE_HZ`), so extrapolation noise does not pollute the highs.

Parameters: `coeffs_orig` / `coeffs_target` are `a[1..=p]` in the analysis convention (fitted in
the analysis domain); `stft_sr` is the STFT-domain sample rate (decides the bin to real frequency
map); `model_rate` is the LPC analysis-domain rate (decides the normalized frequency axis of the
coefficients).

## `soft_limit`

Overall peak <= input peak x 1.6, then tanh soft limiting of samples above the knee. Soft knee:
`|x| <= SOFT_KNEE` passes linearly; above it `f(x) = k + (1-k) * tanh((|x|-k) / (1-k))`, with a
continuous slope at the knee and asymptotic to 1.0.
