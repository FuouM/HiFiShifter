# lpc.rs

Source: `backend/hifishifter-kernel/src/formant_morph/lpc.rs`

LPC analysis and pole (formant) parameterization.

## Contents

- Autocorrelation + Levinson-Durbin: LPC coefficients of one signal frame (an all-pole model with
  `a[0] = 1`) and the residual energy ratio (used by the voicing gate).
- Durand-Kerner complex root finding: factors the LPC polynomial into poles.
- Pole <-> (center frequency, bandwidth) conversion: the physical parameterization of formants,
  and rebuilding the coefficients after shifting.
- `analyze_frame`: the complete single-frame entry with a Hann window.

## Relation to other modules

Shared by `formant_morph/mod.rs` (the DSP main flow) and `formant_morph/analysis.rs` (IPC source
formant statistics), which guarantees "the position the UI shows == the position the algorithm
decided". The complex type uses the crate's existing dependency `num_complex`.

## Maintenance

- Any path returning `None` / an empty vec means "analysis failed", and the caller must take the
  identity pass-through; a fallback constant must never pass as an analysis result (the lesson of
  the 2026-06-30 route).
- Every numeric path must guard against NaN/Inf: non-finite values are dropped, never propagated.
