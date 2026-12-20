# rd_tension.rs

Source: `backend/hifishifter-kernel/src/rd_tension.rs`

Tension on the harmonic branch, implemented in the STFT domain: the spectrum is reshaped per
harmonic according to the glottal source shape parameter Rd. Tension only changes the relative
strength of the harmonics; it does not change f0 and adds no noise. The first harmonic is always
the reference point (see `crate::glottal_rd::GlottalRd::gains`), so perceived loudness stays
stable.

Contents:

- `RdTension::apply`: STFT of a harmonic waveform, per-frame fit of the source Rd, per-harmonic
  gains of the target Rd derived from the tension, ISTFT back to a waveform.
- `RdTension::harmonic_peaks`: magnitude peaks near each harmonic of the source f0 (log-magnitude
  parabolic interpolation), used as observations for the Rd fit.
- Internal STFT/ISTFT: periodic Hann window, `center=True` reflect padding, window-square-sum
  normalisation.

## Relation to other modules

- Called by `HiFiGanStage` in `crate::renderer::chain`, **after HNSep separation and before mel
  analysis**, on the harmonic branch only. The noise branch is untouched so that sibilants and
  breath are not amplified into a "metallic" sound.
- Depends on the LF model and the Rd fit/gains in `crate::glottal_rd`.
- Source and target f0 are injected by the caller as closures (from `clip_midi` and
  `pitch_edit`), so this module does not care about the time base of the curves.

## Origin

Ported from OpenUtau 0.1.571-beta (MIT),
`OpenUtau.Core/Classic/Hifisampler/HifiRdTension.cs` (STFT/ISTFT come from `HifiDsp.cs` of the
same project). This file is a Rust rewrite.

## Maintenance notes

- `HOP` and `N_FFT` are algorithm constants. `HOP` is also the frame-step contract for the source
  f0 curve (callers must sample f0 at the same hop); changing it misaligns frames and f0.
- No renormalisation is done. Output loudness is guaranteed by "first-harmonic gain is always 1";
  extra normalisation would break the "tension does not change loudness" semantics.

## `RdTension::apply`

Harmonic count for the target f0 (up to Nyquist): do not add a `MAX_HARMONICS` cap. The reference
(`HifiRdTension.cs:57`) passes the uncapped `(int)(sampleRate / 2.0 / f0)` and `GlottalRd.Gains`
has no cap either. At low pitch n clearly exceeds 80 (220 Hz -> 100, 110 Hz -> 200). Clamping to
80 would make `GlottalRd::gain_at` return the **last value** for every harmonic above 80
(out-of-range indices use `gains[len-1]`), flattening the high band and losing high-frequency
detail on low notes. `MAX_HARMONICS` applies only to the **fit** path (corresponds to
`MaxFitHarmonics`).

In the fit path, harmonics are taken by `MAX_FIT_HZ / f0` only, with no cap in this layer. The
cap is applied inside `GlottalRd::fit` via `MAX_FIT_HARMONICS` (C#:
`Math.Min(amplitudes.Length, MaxFitHarmonics)` in `GlottalRd.Fit`). Capping in both places would
spread the limit semantics over two modules.

## `periodic_hann`

Periodic rather than symmetric form, matching OpenUtau `HifiStft.HannWindow`. The STFT/ISTFT here
is a self-consistent pair (the ISTFT normalises by the window-square sum); the periodic form
satisfies COLA at `hop = N/8`, so reconstruction has no amplitude modulation.

## `stft_spectrum`

Returns one flat buffer instead of a `Vec` per frame. One frame is 5.8 ms of audio (HOP=256 at
44.1 kHz); allocating and copying per frame would mean about thirty thousand allocations and a
fragmented heap for a 3-minute tension clip. The flat buffer is a single allocation (same style
as the existing `hnsep_dsp`).

## `istft`

Hermitian reconstruction is essential and easy to forget. rustfft's **complex** inverse does not
create negative frequencies: leaving `bins[N/2+1..]` at 0 gives an analytic signal with positive
frequencies only, and taking the real part halves every component (a global 0.5x attenuation with
all harmonics scaled equally, easily mistaken for a wrong gain). OpenUtau uses a **real** inverse
transform (FftFlat `RealFourierTransform`) that derives the negative frequencies internally, so
its code needs no explicit mirror. Here the conjugate-symmetric spectrum is built explicitly:
`buf[N-k] = conj(buf[k])`.
