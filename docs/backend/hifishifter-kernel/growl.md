# growl.rs

Source: `backend/hifishifter-kernel/src/growl.rs`

Waveform-domain growl, ported from the OpenUtau Hifisampler GRWC algorithm.

## Provenance

OpenUtau 0.1.571-beta (MIT) `OpenUtau.Core/Classic/Hifisampler/HifiGrowl.cs` and
[openhachimi/hifisampler](https://github.com/openhachimi/hifisampler) `util/growl.py`
(Apache-2.0). They are the same algorithm; OpenUtau is a C# translation of the upstream Python
reference. This file is a Rust rewrite that keeps the formulas and constants and does not
depend on scipy.

## Algorithm

1. A 4th-order Butterworth high-pass splits the signal into the band above 400 Hz (`band`) and
   the rest.
2. `band` gets pitch modulation driven by an 80 Hz square-wave LFO (±100 cents × strength).
3. The cumulative phase drift is high-passed at 20 Hz (removing the overall time shift), then
   the band is resampled by linear interpolation.
4. `band` is RMS-restored and added to the low part.

The scope is deliberately limited to above 400 Hz: the fundamental and low harmonics stay
untouched so articulation and pitch are preserved.

## Relationship to the caller

`HiFiGanStage` in `crate::renderer::chain` calls it after HNSEP separation, on the harmonic
branch only. When the curve is 0 or missing the caller skips it; this module makes no overall
bypass decision.

## Maintenance notes

- 400 Hz / 80 Hz / 100 cents are algorithm constants matching the hifisampler reference;
  changing them produces a different timbre and needs a new listening comparison.
- Output length always equals input length; all-zero / non-finite input returns an equal-length
  safe result.
