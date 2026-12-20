# common_params.rs

Source: `backend/hifishifter-kernel/src/renderer/common_params.rs`

Mix-level parameter descriptors shared by all synthesis algorithms. Volume, pan and dynamics (dyn)
do not depend on a specific vocoder kernel: the audio engine applies all three sample by sample in
the **mix stage** (`audio_engine/mix.rs` for realtime playback, `audio/mixdown.rs` for offline
export). Every algorithm (none / World / NSF-HiFiGAN / vslib) therefore gets identical semantics,
and they take effect immediately even when Compose is off.

History: vslib once wrote volume/pan into the `VSCPINFOEX2` control points and baked them in during
synthesis. That required three special cases: "does not work when Compose is off", "the mix stage
must skip it" and "the render cache key must include it". That path has been removed completely.
The curves are consumed exactly once, in the mix layer; no processor may apply them again (that
would give double gain).

## `DYN_FOLLOW_ORIG`

Defined in `param_defaults.rs` (a crate leaf shared with `state`), together with `DYN_PARAM_ID`,
`resample_dyn_curve`, `dyn_frame_is_unset` and `dyn_explicit_target` below.

Why a sentinel is needed: the legal range of dyn is `0..1` (0 = full silence, 1.0 = reference
level), so "1.0" semantically means "flatten this section to the reference level" and is **not** a
no-op. "Do not change loudness" can only be expressed by a marker outside the range, `-1.0`.

The sentinel exists only in the backend: `get_param_frames` resolves it to the real original level
on output, so the frontend never sees a negative value; `set_param_frames` clamps any negative
value back to the sentinel on input.

## `DYN_SILENCE_FLOOR`

Lower bound of the **level denominator** of the dyn gain: -60 dBFS. The gain is computed as
`target / max(original, floor)`, so this constant does **two** things:

1. **Defines the "no content" threshold.** An original below -60 dBFS counts as dither or very
   low-level noise. The denominator is clamped to the floor, so the gain is bounded
   (`target / floor <= DYN_MAX_GAIN`), **and** `no_content_fade` smoothstep-fades it to silence.
   "Bounded" alone is not enough: -90 dB dither x 500 still lifts the noise floor to -36 dBFS
   (audible hiss). The floor must be far below normal content levels: real material's soft
   passages, breath and tails are typically at -34 ... -55 dBFS; a threshold at -26 dBFS (the
   historical value 0.05) would misjudge them as noise floor and make them impossible to raise.
2. **Keeps the gain continuous in the original level** (the key to the artefact fix below).

Why clamp the denominator instead of "refusing to amplify": the historical implementation returned
gain 1.0 when the original was below the threshold. That made `gain(original)` have an infinite
step at the threshold, from 1 to `target / threshold` (up to x1000). The per-frame baseline of a
near-zero section jitters right around the threshold, so neighbouring frames jumped between gain 1
and 1000:

- fine zoom: each column covers few frames, so column height jumps randomly between "almost
  invisible" and "full height";
- coarse zoom: a column merges many frames and takes full height as soon as one frame crosses the
  line, so random full-height spikes appear.

Both depend on the zoom level (which frames merge into one column), which is exactly the user
report "random artefacts when zooming horizontally after raising dynamics near zero". Clamping the
denominator plus a smooth fade makes the gain continuous everywhere: no step at the threshold, and
the derivative is continuous too (smoothstep has zero derivative at both ends), so jitter in
neighbouring frames causes only proportionally small changes. The semantics are fully preserved:
`target <= 0` (drawn silence) still returns 0 for any original level.

## `DYN_FADE_FLOOR_RATIO`

Lower end of the no-content fade (= floor x this ratio, i.e. -66 dBFS). Why not "fade from 0": a
fade spanning `[0, floor]` is, on a log axis, the whole range from -infinity to -60 dB with its
midpoint near -66 dB, and "looks almost 0" sections (linear value about 0.0005) land exactly at
that midpoint, so the fade would only halve them and still lift them to near the target level.
Real content sits at -34 ... -55 dBFS (above the floor), with a gap of more than 10 dB to the
-66 ... -90 dBFS dither noise floor. So the transition band is tightened to `[-66, -60]` dBFS:
below the band the factor is 0, real content always 1, and neither is affected.

Warning: same value as the frontend `paramRanges::DYN_CONTENT_FADE_FLOOR_RATIO`; change both
together.

## `DYN_MAX_GAIN`

Dyn gain cap: the multiplier needed to go **from the absolute silence floor to full scale**
(`1 / floor`). It is not an independent policy knob but a corollary of `DYN_SILENCE_FLOOR`. The
semantics of dyn is an **absolute target level**: drawing 0.582 must sound like 0.582. If the cap
were below the multiplier needed to go from the floor to the top of the range, quiet sections
would "draw a target but never reach it"; combined with threshold misjudgement the user sees
"cannot raise it however I edit" (the historical cap x4 = only +12 dB, far less than the x29 needed
to lift -34 dBFS to -4.7 dBFS).

With the denominator clamped to the floor, the upper bound of the gain is
`target / floor <= range top / floor`. If the cap is not below this natural bound, every frame
above the floor can reach **any** legal target; clamping beyond it is never triggered by legal
input and is only a numeric safety net (against absurd gains from out-of-range curves).

Why relaxing the cap has no safety cost: with `gain = target / original`, the output peak is
`original x (target / original) = target <= DYN_VALUE_MAX`, so exact gain **cannot** cause
clipping. The risk of lifting the noise floor into hiss is carried by the **floor** (the real
"has content" criterion), not by this cap. Tightening the cap would only break the target
semantics and buy no protection.

## `VOLUME_PARAM`

Range 0..2 (+-6 dB): with multiplicative gain, boost above 1 and attenuation below 1 cover the
usual range symmetrically; larger overall loudness changes are the job of track gain / mastering
and should not be drawn on a parameter line.

## `DYN_VALUE_MIN` / `DYN_VALUE_MAX`

The `DYN_PARAM` descriptor and the write-path clamp in `set_param_frames` both read these. The two
used to inline their own literals, so the write path stayed on the old upper bound and disagreed
with the descriptor, the conversions and the axis ticks (the same curve meant different things on
different paths).

## `DYN_PARAM`

Per-frame **target level**, multiplier domain, absolute anchor (1.0 = 0 dBFS, 0.5 = -6 dBFS,
0 = silence). Same scale as VocalShifter's DYN: the curve is the level itself, and the render gain
is `target / original` (see `compute_dyn_gain`).

The anchor is absolute: 1.0 is always digital full scale, the same coordinate system as a DAW
peak meter, so a section measured at -4.7 dB elsewhere corresponds exactly to drawing 0.582 here.
Any "normalise to the loudest section of this track group" convention would make the multiplier
lose its absolute meaning and was explicitly rejected (see the header of
`pitch_analysis/dyn_analysis.rs`).

Why the range is 0..1: the anchor is digital full scale, and levels above full scale are clipped
(clamped to +-1) before playback, so drawing above 1.0 has no realisable physical meaning and
would only turn a large area at the top of the curve into an "ineffective edit zone". The usable
range is from 0 dBFS down to silence, so the whole range is 0..1 and the panel height is spent on
the meaningful part.

## `automation_curve_pad_value`

Reference value used when filling or shifting ranges. It differs from `default_value` only for
`dyn`: the descriptor default is 1.0 (= flatten to the reference level), while "no data for this
frame" should mean "follow the original", i.e. `DYN_FOLLOW_ORIG`. Using the descriptor default
would make move / stretch / copy of a segment write 1.0 into the new range out of thin air and
flatten the original volume envelope there: silent loudness corruption.

## `DYN_NO_CONTENT_LEVEL`

Level that the "original value" of the DYN line maps to where **no clip covers** the range.
Why 0 and not the descriptor default 1.0: `dyn_orig` is "the original level of this frame under
the current layout"; a frame covered by no clip **has no sound**, so its level is 0. The old
implementation treated "no baseline" as "back to the descriptor default", so blank regions were
drawn on the dyn line as **0 dBFS full level**, contradicting the waveform of the same span (a
flat silent line) and showing the user an envelope that exists out of thin air. 0 (silence) is the
real level of that range and the only self-consistent way to show "no content here".

It only affects display: the `orig`/`edit` planes of `get_param_frames` are decided by it, while
the render layer's undrawn frames still use the [`DYN_FOLLOW_ORIG`] sentinel (gain 1) and are not
silenced because 0 is displayed here.

## `dyn_orig_level_at`

The single rule for the DYN original level of a frame (`orig` plane). Missing curve / out of
range / non-finite / <= 0 all mean "no audible content in this frame" and fall to
`DYN_NO_CONTENT_LEVEL`. The app (`editor::params::get_param_frames`) and the plugin/ARA
(`render::document::read_authority_frames`) display exits must share it: a fork would draw
different dynamic baselines for the same project in the two hosts.

## `sample_dyn_curve_at_frame`

Samples the DYN curve target level at an **absolute frame**. The key difference from
`sample_automation_curve` (used by volume/pan) is the **out-of-range semantics**: the latter holds
the last value out of range, which is right for "volume hold", but DYN means `target / original`,
and holding the last target beyond the curve imposes the same target level on all later audio
frame by frame. This is "end-point pollution" (the formant parameter had the same class of problem
historically, see the comment of `renderer/chain.rs::sample_curve_at_abs_sec`).

So out of range falls back to the `DYN_FOLLOW_ORIG` sentinel (= follow the original, no-op), not:

- holding the last value: pollution;
- the descriptor default 1.0: that means "flatten to the reference level", also pollution.

The boundary convention matches the formant fix: `[len-1, len)` is the hold interval of the last
element itself and still returns the last value; only `idx >= len` is out of range. The frame
index is computed from **absolute time**, from the same source as volume/pan, keeping the three
curves on one axis.

## `compute_dyn_gain`

Semantics (same as VocalShifter's DYN):

- target is the sentinel (negative) -> follow the original -> gain 1.0;
- target <= 0 (drawn silence) -> 0.0 **for any original level** (the signal itself x 0);
- otherwise `target / max(original, floor) x no_content_fade(original)`; the first factor is
  clamped to `[0, DYN_MAX_GAIN]`, the second is the smoothstep coefficient of `no_content_fade`.

Responsibilities of the two factors:

- **Clamping the denominator** makes the gain continuous and **bounded** in the original level (as
  original approaches 0 it approaches the bound `target / floor`, instead of the step produced by
  "refuse to amplify", where baseline jitter near the threshold makes neighbouring frames jump
  between gain 1 and 1000, showing up as random artefacts depending on how zoom merges frames).
- **No-content fade** turns "bounded" into "inaudible". With the denominator clamp alone, -90 dB
  dither is still amplified x500 to -36 dBFS (audible hiss). The floor means "no content" by
  definition, so material below it, however high the user pulls the target, must fade to silence.

See `DYN_SILENCE_FLOOR`.

## `no_content_fade`

Smooth "has content" factor of the original: constantly 1 above the silence floor, smoothstep fade
to 0 below.

Why not a hard threshold: a hard threshold gives a step at the threshold (gain 1 to
`target / threshold`), and the per-frame baseline jitter of near-zero sections turns it into random
clicks. This is exactly why `DYN_SILENCE_FLOOR` rejected "stop amplifying below the threshold".
Smoothstep has a **continuous derivative** at the threshold, suppressing the noise floor without
introducing a new discontinuity.

Why judge by the original (not the target): "has content" is a property of the material,
independent of how high the user draws. The same dither noise floor should not become hiss when the
user raises the target, nor "suppressed hiss" when the user lowers it. Judging by the original
makes both edits converge to silence.

Effect on undrawn frames: their gain is `original / max(original, floor)`, exactly 1 above the
floor and < 1 below it, i.e. "fade to silence where there is no content". This matches the floor's
own meaning (real soft passages / breath / tails sit at -34 ... -55 dBFS, all above the floor and
unaffected).

## `resample_dyn_curve`

(In `param_defaults.rs`.)

Linear time-domain resampling of a DYN curve: **never interpolate across the sentinel**.

Why the generic linear resampler cannot be reused: the `-1` of `dyn` (`DYN_FOLLOW_ORIG`) is not a
number but the marker "follow the original (gain 1)". Computing `lo + (hi - lo) * frac` between it
and a neighbouring real target yields a run of negative / near-0 intermediate values, while
`compute_dyn_gain` means `target < 0 => 1` and `target <= 0 => 0`. An "entirely undrawn" span would
be read as **flatten to silence**, with one-off gain tails on both sides of the boundary.

Where it is triggered: stretch commit with "lock parameter lines" on, in the write phase of
`TimelineState::stretch_linked_params_in_root_range`. Because it writes **persistent state**, the
symptom is "drag preview fine, waveform collapses after release", and it does not recover until
undo.

Criterion (same technique as pitch's "do not interpolate across 0", but nearest sampling):

- both ends explicit targets: regular linear interpolation;
- otherwise take the original value of the **nearer end** (`frac < 0.5` takes lo, else hi), and
  normalise a sentinel back to `DYN_FOLLOW_ORIG`.

The conservative direction is deliberate: better to judge a half cell at the boundary as "undrawn"
(a no-op, gain 1 to the ear) than to materialise "undrawn" into an explicit target level, which
would be silent loudness corruption.

## `dyn_resolved_target_at`

Single resolution rule for the DYN target level of one frame: drawn frames (finite and >= 0) are
returned as is; undrawn frames follow the frame's **original level** (= gain 1; where there is no
content `no_content_fade` still fades).

Why there must be one implementation: the same decision determines three things:

1. the `edit` output of `get_param_frames(dyn)`: the curve the frontend draws;
2. the `target` output of `get_dyn_baseline_window`: the preview window during dragging;
3. the per-frame gain of `resolve_dyn_curves_for_audio`: what is actually heard.

If they fork, "waveform demo and actual playback disagree" appears (this project's top taboo; the
isomorphism convention of frontend `paramRanges::computeDynGain` and backend `compute_dyn_gain` is
the same). Any change of the decision must be made in this function.

## `dyn_frame_is_unset`

(In `param_defaults.rs`.)

For the `get_param_frames(with_sentinel)` bitmap. The bitmap and the target-level resolution
**must share their source**: write-back paths (smooth / quantise / average / drag commit /
copy-paste) rely on "which frames are undrawn" to write the sentinel back unchanged; once the
decision forks from the resolution, undrawn frames get materialised into explicit target levels.

## `resolve_dyn_curves_for_audio`

Nothing drawn means a byte-exact bypass. This is a hard audio-safety invariant, not an
optimisation. The resolution rule for undrawn frames is "target = the original level of the frame"
(see `dyn_resolved_target_at`), intended to make the junction between drawn and undrawn sections
continuous. It has a fatal side effect: when the whole curve is undrawn, every resolved frame
equals the baseline, so `compute_dyn_gain` degenerates to `no_content_fade(baseline)` and **DYN
becomes a silence gate driven by the loudness analysis curve**. The baseline is an analysis
derivative (`assemble_dyn_orig_from_cache`); its 0 only means "no content was analysed in this
frame", which may be real silence in the material or just a window boundary under this
geometry/direction. Using it as gain 0 punches digital zeros into **frames with content**.
Measured on a real 31.8 s vocal: silent sections went from 4 to 38 and the total silence from
63k to 221k frames, sounding like "a silent dropout every little while".

When the user has not drawn DYN, the DYN stage must have **no effect at all** on the audio; "no
edit" and "drew a curve exactly equal to the baseline" must be indistinguishable to the ear (the
latter cannot be drawn anyway). So an entirely undrawn curve returns empty planes: both engines'
`dyn_gain_at*` short-circuit "empty curve => 1.0", and the audio is bit-identical to DYN being off.

The target plane has one spare end frame (stored length + 1). The baseline plane is handed to the
engine **unchanged**: the fade criterion depends on it, so it must not be clamped in advance.
