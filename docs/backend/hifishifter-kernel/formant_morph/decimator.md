# decimator.rs

Source: `backend/hifishifter-kernel/src/formant_morph/decimator.rs`

Anti-aliasing decimator for formant analysis.

## Contents

`Decimator`: FIR low-pass + integer decimation, bringing mono PCM of any sample rate down to the
formant analysis domain (target about 11 kHz). The analysis rate is `in_rate / D` (D an integer
decimation factor), so callers must use the return value of `analysis_rate()` for frequency
conversion rather than assume it equals the target rate exactly (for example 48k -> 12k,
44.1k -> 11.025k).

## Relation to other modules

Used only by `formant_morph/mod.rs` and `formant_morph/analysis.rs`. It deliberately does not
reuse `mixdown::linear_resample_interleaved` (linear interpolation has no anti-aliasing; 48k to 11k
would alias and pollute the LPC pole estimate).

## Design points

- Blackman-window sinc low-pass (N=129): stopband >= -58 dB, transition band about
  `5.5 * in_rate / N`, passband upper edge about `0.45 * in_rate / D - trans / 2`, so F2 (<= 3.2 kHz)
  is not attenuated.
- With `D = 1` it is a strict identity pass-through (sample for sample), no filtering.
- The filter has a group delay of `(N-1)/2` samples and the output is aligned by the overall delay
  (callers process by buffer and do no sample-level alignment; frame analysis is insensitive to a
  fixed delay).

## Maintenance

- Never skip the low-pass and decimate directly when `D > 1` (it aliases).
- The taps are normalized to DC gain 1, keeping passband loudness unchanged.
