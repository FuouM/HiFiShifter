# fade_curves.rs

Source: `backend/hifishifter-kernel/src/fade_curves.rs`

Mathematical core of REAPER-style clip fade-in / fade-out curves. It is kept **formula-level
identical** to the frontend `frontend/src/components/layout/timeline/reaperFade.ts` (both sides
have property tests and the same set of golden-value anchors); change one side only together with
the other.

## Model (reverse-engineered from REAPER measurements)

The seven presets are **named anchors on one continuous bending axis**. In the rising view
`g_in(t) = t^e`: `e < 1` is convex (fast start), `e = 1` is a straight line, `e > 1` is concave
(fast end). The S family is a symmetric ratio curve `g(t) = t^a / (t^a + (1-t)^a)` (`a >= 1`).
The curvature `dir` in `[-1, 1]` is normalized through the direction mirror sigma (fade-in +1 /
fade-out -1) onto the driving axis `u = sigma * dir`: `log2(e) = log2(p0) + k * (u - u0)`. (See
the TS-side module docs for details.)

## Endpoint landing (de-click)

A power-family curve can have an infinite slope at an endpoint (with `e < 1` a fade-out's tail
`g(eps) = eps^e` drops extremely fast), so per-frame point sampling leaves a non-negligible gain
step at the end of the clip, heard as a click. Every curve therefore gets a raised-cosine landing
window: a fade-out smoothly pulls the gain to 0 over the last `FADE_LANDING_FRAC` of the interval,
and a fade-in lifts it from 0 symmetrically at the start (C1 joint, zero slope at the endpoints).
Interior sample points (golden anchors with t <= 0.75 / >= 0.25) are unaffected.

## `FADE_LANDING_FRAC`

The tail of a fade-out / head of a fade-in is covered by the raised-cosine window and pulled
smoothly to / from 0. 1/8 is chosen: in the worst "slow then fast" combination (`e` about 0.04) the
per-frame gain step of a 10 ms fade (N about 480) stays at most about 2.4%, inaudible; a smaller
tau would squeeze the residual step into a single sample. The middle of the curve (the golden
anchor range) is completely unaffected.

## `is_supported_fade_shape`

`resolve_shape` silently degrades any **other** input to `LinearPower`. That is a "saves fine, reads
back changed" trap (for example `0.5` would render as linear). Use this guard before persisting a
shape; it matches the accepted domain of `resolve_shape` exactly.

## Host continuous two axes `(curvature, S)`

Formula-level identical to the frontend `reaperFade.fadeGainAxes` (each side has a golden-value
test pinning the same sample points); change one side only together with the other.

Why a separate set: REAPER >= 7.81 fades are decided together by **two orthogonal axes**,
`D_FADE*DIR_NEW` (curvature) and `D_FADE*DIR2_NEW` (S) (see `fade_axes`). No shape number is
available on the host axes, so the curve must be evaluated directly from the two axes.

Model: the two axes each drive a transform and the transforms **compose**: `g(x) = S_a(x^e)` with
`e = E(curvature)` (power-family exponent) and `a = A(S)` (S-family steepness). `S_a(y) = y^a /
(y^a + (1-y)^a)` is exactly the identity at `a = 1`, so the two families join naturally at
`(0, 0)`. The composition stays monotone with exact endpoints, and the two axes are **orthogonal**
(`curvature` only enters `e`, `S` only enters `a`).

Anchor source: the five curvature anchors are the `p0` of each power-family preset, and the two S
anchors are the `a0` of `S_ANCHORS`. They are not newly invented numbers, so the table and the
curves cannot drift apart.

## `s_steepness_knots`

`S_{1/a}` is exactly the functional inverse of `S_a`, so negative S is the "reverse S" of positive
S. The negative half has **no measured data** (the measured table only has `S` in `{0, 0.5, 1}`);
this mirror is a bounded extrapolation awaiting evidence.

## `ClipFade`

One clip's fade parameters (constant per frame): fade-in / fade-out frame counts and shape LUTs,
the fade-out interval start, and the clip's total length. The app's preview path
(`audio_engine/mix.rs`) and export path (`mixdown.rs`) **share** this one struct. Before, there
were two line-by-line copied application loops, and the symptom of "change one, miss the other" was
exactly "preview != export", discoverable only by ear.

Why a struct instead of 7 positional parameters: their types are nearly all the same (`u64` /
`Option<&[f32]>`), so swapped arguments still compile and only show up in what you hear, exactly
the class of bug this type removes. With named fields the call site is self-explanatory and the
struct can be built once outside the loop.

### `ClipFade::gain_at`

The semantics (previously copied separately in both sides' comments, now consolidated here):

- Fade-in samples at the **frame centre** (the first frame uses `1/N`, not 0), so the first frame
  is not hard-zeroed.
- The fade-out table descends sampled by **progress consumed inside the interval** (1 at t=0 to 0 at
  t=1). Indexing must use progress rather than remaining ratio; reversing them turns the whole
  fade-out into a fade-in (a historical bug).
- Progress starts at `1/N` and ends at 1 (endpoint locked: the last frame of an N-frame interval
  has gain exactly 0, avoiding a gain-step click at the curve tail); the interval start is supplied
  by the caller (it shrinks when content runs out).
- Progress > 1 (a shrunk fade-out finished before this frame) means the frame is silent.

## `global_fade_lut`

With `mode_out=true` it builds the table after the fade-out side's sigma mirror. Consumers:
fade-in index = progress x N; fade-out index = **remaining ratio** x N (entry x of the table is the
moment "ratio x remains"), so in time it decays from `g(x=1)` to `g(x=0)` and the mirror is done
without reversing the table.
