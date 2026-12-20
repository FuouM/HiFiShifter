# formant_morph/mod.rs

Source: `backend/hifishifter-kernel/src/formant_morph/mod.rs`

Clip-level formant morphing: LPC pole shifting plus STFT-domain magnitude-ratio filtering.

Contents:

- `apply_formant_morph_mono` / `apply_formant_morph_interleaved`: the stable public API
  (signatures compatible with the 2026-04-30 design spec, so callers needed no change).
- `vowel_formant_preset`: vowel preset lookup (pure utility, currently not wired in).
- The shared constant table (analysis rate, LPC order, candidate ranges, limiter); the tuning
  entry point lives there.

## Relationship to other modules

- Called by `formant_cache.rs` when it rebuilds a clip cache.
- Cache results are consumed indirectly by `audio_engine/snapshot.rs` and
  `commands/playback.rs`; `audio/mixdown.rs` (export) also consumes them through
  `formant_cache`.
- Submodules:
  - `decimator.rs`: anti-aliased decimation into the analysis domain.
  - `lpc.rs`: autocorrelation, Levinson-Durbin, Durand-Kerner root finding, pole conversion.
  - `track.rs`: formant candidate selection and track smoothing.
  - `correction.rs`: target poles, frequency-domain ratio H(k), voiced gate, energy
    alignment, soft limiter.
  - `analysis.rs`: source-formant statistics for IPC (shares the analysis code with the DSP).

## Algorithm (rewritten 2026-08-31, replacing the old STFT cepstral-envelope warp)

1. Decimate to ~11 kHz and use a low-order LPC (order 12) so the poles are real formants
   rather than harmonics. The old route (R1) had a cepstral lifter resolution of 200-400 Hz,
   so the correction filter had no peak/valley structure and could not move anything.
2. Candidate selection (frequency / bandwidth / spacing / prominence). A failed frame passes
   through as identity; there is no interval-midpoint constant fallback any more (old route
   R2: fake anchors left the mapping almost static).
3. F1/F2 tracks get a median filter, a rate limit and interpolation to remove per-frame
   jitter (old route R3).
4. In the STFT domain apply the magnitude ratio H(k) = |A_orig/A_target| and keep the
   original phase untouched. There is no in-frame IIR resynthesis, which avoids the
   truncation and instability of the 2026-04-30 LPC route.
5. Per-frame RMS alignment plus a soft limiter replaces the hard clamp at the end.

Maintenance rules:

- The public API's equal-length-output contract must hold: on failure or when not
  applicable, return a copy of the original PCM.
- No new protection logic may introduce gain that jumps frame to frame; it needs temporal
  smoothing.

## `apply_formant_morph_mono`

Pipeline:

1. Entry validation (disabled / empty input / low sample rate / short input / strength near
   0) bypasses directly; target parameters are clamped to the same range as the frontend.
2. Analysis domain: anti-aliased decimation, per-frame LPC (order 12), root finding, poles,
   candidate screening (failed frames do not participate), track extraction with median and
   rate-limit smoothing. If no frame has any qualifying candidate the result is strict
   passthrough (no STFT round trip).
3. STFT domain (2048/1024, hop = N/4): for each hop take the nearest analysis frame's
   `A_orig` coefficients and poles, shift the F1/F2 poles along the smoothed track and
   `strength`, rebuild `A_target`, and apply the magnitude ratio H = |A_orig/A_target| with
   the phase fully preserved. The gain exponent is a temporally smoothed voiced gate;
   afterwards a per-frame RMS alignment is applied.
4. iSTFT / OLA (window² normalization), then global peak protection and soft limiting.

Returns PCM with the same length as the input. On failure or when not applicable, it
returns a copy of the original PCM (callers always get equal-length output).
