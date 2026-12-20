# pitch_bridge.rs

Source: `backend/hifishifter-kernel/src/pitch_bridge.rs`

The **pure math** between parameter lines and host envelopes: time-domain conversion,
envelope sampling and breakpoint simplification.

## Why a separate module

The same conversion appears three times: the standalone App exporting `.rpp`, the standalone
App importing `.rpp`, and the plugin / ARA host converting in real time. Writing it three
times directly causes "the same curve sits at different positions in the exported file and in
the plugin", the hardest class of bug to notice: it just sounds "a little off". Time-domain
conversion and breakpoint simplification live here so all three call a single source.

## The time domain has a single conversion point

The horizontal axis `u` of a host envelope is the **take's playback time x rate**:

`u = (t - item_start) x |rate|`

`u = 0` is at the take's **in point** (where `SOFFS` sits) and grows along the playback
direction; media file time is `SOFFS + u` (a reversed take decreases in the opposite
direction).

Why it is not media time: measured on real rendering (REAPER 7.85), on the same take
geometry, writing points at `u = SOFFS + offset` has **no effect at all (not one semitone)**,
while writing at `u = offset` immediately produces a +12 semitone ramp. `STARTPOS` / `MODE`
(reverse) / `LOOP` do not enter the coordinate either, and changing `SOFFS` does not make the
host re-base (`PT` is preserved verbatim). So no call site may add the source start again:
one extra `SOFFS` shifts the whole curve, which sounds like "the whole clip is out of tune".

A reversed take is the same: `u` is **playback-order** time, the direction is expressed by
SECTION and does not change the coordinate domain. The module therefore provides only the
pair `offset_to_take_u` / `take_u_to_offset`; no call site may multiply by the rate again.

## Second pure-math problem: filling unvoiced frames

The analysis product uses `0` as the sentinel for "this frame has no pitch", while the host
envelope is a **continuous control signal**: it has no frames and no "do not process this
frame". Writing 0 frame by frame makes the pitch shifter pull the ratio from +12 to 0 and back
to +12 within tens of milliseconds. `fill_unvoiced_offsets` takes "no pitch" out of the
**value** and replaces it by "follow the neighborhood"; the four modes are in `UnvoicedFill`.
Filling and breakpoint simplification are **two steps**: fill first, simplify after (endpoint
forcing and same-timestamp merging both live in simplification).

## `SIMPLIFY_TOLERANCE_PITCH`

Why 0.02: writing a point every 5 ms gives 36000 points for a three-minute clip, which hangs
REAPER's envelope editor. 0.02 semitone = 2 cents is below the human discrimination threshold
in normal contexts and compresses a smooth curve to a few dozen points. The standalone App's
export and the plugin bridge share this one number, otherwise "the export sounds right but the
plugin does not".

## `EnvelopePoint`

`time` is in the **envelope's own time domain** (take playback time x rate `u`, seconds; `u =
0` at the in point, see the module notes) and `value` is the point's value (semitones for the
pitch envelope). Both may be negative: `u` is genuinely negative on a left-extended item.

## `sample_envelope`

Linear interpolation on the envelope. Why endpoint values outside the range rather than 0:
REAPER's envelope **holds** the end values outside the first/last point (no points = default
value, points = endpoint hold). Treating it as 0 would turn "+2 semitones everywhere" into 0
before the first point, and the user hears a jump at the start.

## `build_take_pitch_points`

Three steps: sample, simplify breakpoints, convert to the `u` domain, and **force both
endpoints** (`u = 0` and `u = length x rate`).

Why the endpoints must be forced: REAPER envelopes have hold semantics before the first point
and after the last. Without forced endpoints the start and end segments of a clip inherit the
neighbors' values, which is especially visible across item boundaries (two clips on the same
track pollute each other).

## `simplify_breakpoints`

Compresses per-frame samples to polyline breakpoints. Writing a point every 5 ms gives 36000
points for a three-minute clip and the envelope editor hangs. Conventions:

- **everything within tolerance of the default value** gives an empty result (no envelope is
  written, the host state is untouched);
- **forced endpoints**: always write `range_start` and `range_end` (do not rely on hold
  semantics across item / segment boundaries);
- **flat non-default gives exactly 2 points; a slope gives only its knees**.

O(n) fast path: constantly flat / fully linear (the most common shape) gives the two
endpoints directly.

Same-timestamp points must merge; do not delete this "for continuity": a host envelope cannot
hold two values at one `u`. Two values mean "two segments at this instant" and the host can
only pick one, which is not ours to decide. This merge is also why a vertical step cannot be
written: the step of unvoiced filling with `ramp_frames = 0` is expressed as a **5 ms ramp**
between two adjacent frames. That is the **result**, not a defect: for a longer transition
tune `UnvoicedFillPolicy::ramp_frames`, do not change this.

Chord-slope window: the greedy "how far can we see from the anchor" test. A candidate chord
(anchor -> f) holds iff every intermediate sample p satisfies
`|v_p - va - slope x (t_p - ta)| <= tolerance`. Solving that inequality once for `slope`
turns the constraint into an interval (window); intersecting the windows of intermediate
samples one by one is O(1), so the whole greedy pass drops from rescanning `[a+1, f)` for
every candidate (quadratic) to linear. It is algebraically equivalent to direct evaluation,
just computing the same constraint in a different order. Motivation: a long straight segment
followed by a knee (a glide into vibrato) used to land exactly on the quadratic path; a
three-minute curve of 5 ms frames is about 36000 samples and about 10^8 float evaluations,
and the envelope write happens on the UI thread when an edit settles, so it was a perceptible
stall.

Inline notes of the same function:

- the feasible slope window of chord (anchor -> f): an empty constraint set means every slope
  is feasible;
- same degenerate branch as direct evaluation: the end point and the anchor are almost
  simultaneous, the chord has no slope;
- the end point f becomes an intermediate sample of the next candidate, so merge its window
  into the intersection (the constraint is trivially true for f itself, since the chord passes
  through it; direct evaluation does not check it either). When `span == 0` (same instant as
  the anchor) the deviation is independent of the slope and always within tolerance, and was
  just passed by value difference above, so it contributes nothing to the window and is
  skipped (this also avoids an inf/NaN from dividing by 0);
- time going backwards (malformed input): dividing by a negative number flips the interval
  endpoints;
- final endpoint (forced): when the last value equals the end value within tolerance, extend
  the last point to `range_end` instead of appending a fourth point, keeping the "linear
  segments have only endpoints" compactness invariant.

## Unvoiced-frame filling (export side)

The analysis product `pitch_orig` uses `0` as a sentinel that means three things at once:
"this frame has no F0", "not analyzed yet" and "out of range". The host's take pitch envelope
is a **continuous control signal** with no frames and no "do not process this frame".
Writing a per-frame "do not process" as an explicit 0 point makes the host's pitch shifter
pull the ratio from +12 to 0 and back to +12 within 1-2 frames: a "clunk" at every consonant.

Filling takes "no pitch" out of the **value** and replaces it by "follow the neighborhood".
Three premises:

1. It only acts at the **export boundary** (`compute_clip_take_pitch_offsets`). The same
   offsets also feed the renderer's child-track offsets, and the renderer's semantics for
   frames without F0 is "no transform"; changing that would change rendering as a side effect.
2. `voiced` means "at least one side defines a pitch", **not** "offset is not 0" and **not**
   `orig > 0 && edit > 0` (see the docs of `fill_unvoiced_offsets` for the consequences).
3. Filling happens **before** breakpoint simplification: the simplifier's endpoint forcing
   and same-timestamp merging stay unchanged.

## `UnvoicedFill`

Why it is not called "smoothing": smoothing would change the curve the user drew. Only frames
that "originally had no value" are touched: voiced frames the user deliberately drew as 0
(`voiced = true, offset = 0`) must not change by a single byte.

- `Zero`: today's behavior, unvoiced frames stay 0. **This is the regression switch**:
  `fill_unvoiced_offsets` returns the input as is on its first line, so the output must be
  byte-identical to before filling was introduced.
- `Hold`: always hold the previous voiced value; interpolate only over fully silent gaps.
- `Bridge`: short gaps interpolate; long audible gaps hold the previous value; silent gaps
  interpolate. **Default.**
- `Dry`: short gaps interpolate; long audible gaps hold 0 (with a ramp); silent gaps
  interpolate. Why this mode must exist: the renderer mixes frames **with no value on the
  pitch line** (sibilants, plosives, silence) back unchanged
  (`world_vocoder::hand_back_unpitched_frames`), so they are not pitch-shifted in the plugin
  anyway. This mode is a candidate for "aligning with the renderer": sibilants are not shifted
  in REAPER either. Which mode sounds better depends on material and algorithm and can only be
  decided by A/B on a real host, so there must be a path that compares them directly.

`UnvoicedFill::from_name`: lenient parsing; **invalid values fall back to the default** and do
not error. The config is hand-editable text, and one typo must not make the whole settings
load fail (as with the existing convention of `ExportSettings`). `as_name` is the canonical
name (inverse of `from_name`, for config write-back and logs).

## `MAX_BRIDGE_MS`

The upper bound of a short gap (milliseconds). **Stored in frames, declared in milliseconds**:
the frame period is not a constant.

Why 30 ms and not the "longer is smoother" 120 ms: the renderer fills holes for the same
thing in two places, both at 15 ms (`world_vocoder::cleanup_f0_inplace` for the estimator,
`close_pitch_gaps` for the pitch line). 120 ms would cover typical sibilants (80-150 ms) and
shift in REAPER the passages the renderer **deliberately** keeps dry: that does not fix an
inconsistency, it creates another. 30 ms covers plosives (5-20 ms) and short breaths while
staying far below the shortest typical sibilant.

## `MAX_BRIDGE_SPAN_SEMITONES`

The maximum offset difference between both ends that still allows interpolation. Interpolate
only for the same sign and a small difference: at a breath between "+12 in the previous
phrase, -5 in the next", interpolation would invent an intermediate pitch nobody drew, and
that pitch would **cross 0** (the stretch with zero shift lands in the middle of the breath).

## `SILENCE_PEAK`

The peak gate that decides "silence" (`1.0` = 0 dBFS, 0.003 is about -50 dB). The basis is
the **peak**, not RMS: the input is the per-frame peak level of `dyn_orig`. The renderer's
comparable criterion (the former `WORLD_DRY_SILENCE_RMS`, 20 ms window RMS) was removed along
with "the dry/wet gate is now decided by the pitch line"; the export side need not follow it,
because whether the pitch line has a value is already explicit information that need not be
inferred back from level.

## `bridge_frames_for`

Milliseconds to frames: **the only implementation of threshold conversion** (shared by the
defaults and the environment override). Same lower bound as `cleanup_f0_inplace`: any gap
counts for at least one frame, otherwise `max_bridge_frames` degrades to 0 and every short
gap is judged long. `0` ms is a valid value meaning **interpolation disabled** (equivalent to
"pure hold"), the mode A/B tests need most.

## `UnvoicedFillPolicy`

The set of constants used when the export side fills unvoiced frames.

Why every threshold is stored in **frames**: the frame period is not a constant
(`frame_period_ms` is a project-level setting). Declare in milliseconds, convert once in
`for_frame_period`, and comparisons then do no division.

`ramp_frames`: how many frames at the end of each hold segment are used for a linear
transition. `0` does **not** mean "no transition": a vertical step cannot be written (the
simplifier's same-timestamp merge collapses two points at the same instant into one), so `0`
gives a **5 ms ramp** between two adjacent frames. The parameter therefore only decides "5 ms
or 20 ms", by listening, not by correctness.

### `UnvoicedFillPolicy::with_env_overrides`

Environment-variable A/B override. Why it must exist: the correct values of these four
constants can only be found by listening. With it, an A/B test needs no recompile, no config
change and no host restart: swap in a different clip in REAPER and compare. Without it every
listening experiment costs a full build plus a plugin reinstall.

| Variable | Field |
|---|---|
| `HIFISHIFTER_TAKE_PITCH_UNVOICED` | `fill` |
| `HIFISHIFTER_TAKE_PITCH_MAX_BRIDGE_MS` | `max_bridge_frames` (after conversion) |
| `HIFISHIFTER_TAKE_PITCH_RAMP_FRAMES` | `ramp_frames` |
| `HIFISHIFTER_TAKE_PITCH_SILENCE_PEAK` | `silence_peak` |

Values that cannot be parsed **keep the original value** (no partial override, no error): a
typo must not silently drop the export behavior into some "half default" combination.

### `UnvoicedFillPolicy::with_overrides_from`

The implementation of `with_env_overrides`, with an injectable value source (hence
testable). Why it does not read `std::env` directly: `set_var` is unsafe in multi-threaded
tests, and an "environment-variable hook" is exactly the kind of code that gets written and
never verified again. Taking a lookup closure makes "parse failure keeps the original value"
genuinely testable.

## `fill_unvoiced_offsets`

Fills **unvoiced frames** of the export-side per-frame offsets with continuous neighborhood
values.

Parameters:

- `offsets`: per-frame semitone offsets from `compute_clip_export_pitch_offsets`;
- `voiced`: which frames have a pitch defined on **at least one side**. The criterion is
  `(pitch_orig > 0) || (pitch_edit > 0)`, word for word the same as
  `PitchCurvesSnapshot::is_voiced_at_time`.

  The step most easily done wrong: it must not be `orig > 0 && edit > 0`. A voiced frame that
  was never edited has `edit == 0` (untouched by the user, so no offset is needed); judging
  that way classifies **whole stretches the user never edited** as unvoiced and fills them
  with a neighbor's value, which adds a pitch shift out of thin air. It also cannot be
  inferred back from `offset != 0`: the user may draw the pitch back to the original, or draw
  a whole stretch as 0.
- `energy`: per-frame peak level on the **same grid** as `offsets` (`dyn_orig`, `1.0` = 0
  dBFS). `None` = **unknown**, treated as "audible" (conservative hold). **Never pad with 0**:
  padding 0 turns "unknown" into "certainly silent" and long gaps would take the
  interpolation path.
- `policy`: see `UnvoicedFillPolicy`.

Returns a new table of the same length as `offsets` (when `voiced` is shorter, the tail
frames are kept as is).

The regression switch must be on the first line: `Zero` does not even read `voiced`;
"byte-identical to before the change" should not need reading code to judge. The same holds
when there is no mask (the old behavior).

Long silence: whatever is filled does not affect what is heard, but **filling 0 leaves a
step**, and that step lands right on the next phrase's onset. Interpolating through silence is
inaudible, removes the step and saves breakpoints (a straight line is 2 points).

## `run_is_silent`

Whether the **whole run is below the silence gate**.

Non-finite values count as "audible": a NaN level means "unknown", and treating "unknown" as
silence would send a long gap down the interpolation path, which is exactly "inventing an
intermediate pitch". The conservative direction is hold. A level table shorter than the
window also counts as "unknown": `dyn_orig` on a partial cache hit returns "what is available
so far".

## `lerp`

Linear interpolation that leaves the endpoints untouched. The formula is word for word the
same shape as `world_vocoder::cleanup_f0_inplace`: both sides fill the same thing ("this
frame has no pitch") and must produce the same line, otherwise "what the plugin filled and
what REAPER filled are not the same shape". `(k + 1) / (len + 1)` guarantees neither end is
rewritten.

## `hold_then_ramp`

Hold `from` first, then climb linearly to `to` over the last `min(ramp, len)` frames. `to` is
the **actual value of the next voiced frame** (not `from`, not the interpolation end point):
right after this run the host must connect to that value, so the ramp's end point must
coincide with it, otherwise the end of the transition gets one more corner.
