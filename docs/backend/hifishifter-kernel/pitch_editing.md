# pitch_editing.rs

Source: `backend/hifishifter-kernel/src/pitch_editing.rs`

Pitch edit decisions and the per-clip rendering glue: effect gates (breath / tension / growl
/ formant), stretch decisions, export pitch offsets and the channel fan-out.

## `HIFIGAN_SEPARATION_GATED_CURVES` / `hifigan_tension_active_for_clip`

`hifigan_tension_active_for_clip` is the **decision-side** criterion for whether the tension
curve is active inside a clip interval. It decides pre-rendering, skipping external time
stretching and whether export can reuse the render cache. It does not apply tension; that
happens in `renderer::chain::HiFiGanStage::apply_rd_tension`.

Why it checks the switch: `breath_enabled` (UI name "breath separation") is the premise of
tension. When it is off the curve is already stripped at the `ClipProcessContext` construction
point and does not take part in synthesis. If the decision side did not check the switch,
`audio/mixdown.rs` would give up cache reuse because this function returns `true` and perform a
re-render that is correct but entirely wasted. The two sides are both needed and share
`extra_param_enabled(.., "breath_enabled")` as the criterion: the decision side avoids needless
re-renders and stretch decision drift, the synthesis side (curve stripping at the context
construction point) guarantees the effect really does not apply.

Why these three curves are gated when separation is off:

- `breath_gain`: the mix-in gain of the noise branch, which only exists in the HNSEP separation
  path.
- `hifigan_tension`: Rd tension. It only reshapes the **harmonic** branch and also depends on
  separation.
- `hifigan_growl`: GRWC growl. It only modulates the **harmonic** branch, same dependency.

`formant_shift_cents` is **not** among them: formant goes through the mel stage `keyShift`,
independent of HNSEP, and keeps working with separation off. Key names match the parameter
descriptor ids of `renderer::chain`; the constants are defined here to avoid string literals
drifting in two places.

## `gate_hifigan_effect_curves`

Implements the requirement "switch off means breath and tension do not take part in
synthesis" on the **synthesis side**. If the switch is on (or the curve does not exist) the
input is returned borrowed with **zero clones** (common path); if it is off and gated keys
exist, it clones once and removes them.

Why curves must be stripped rather than zeroed: a **missing** curve is the project's existing
"unedited" semantics (`breath_gain` missing: default gain 1.0, noise mixed back as is;
`hifigan_tension` missing: no tension), while `breath_gain = 0` means "mute the whole noise
branch", which is **different behavior** and sounds different.

Two gates, both in this one function: (1) Compose off strips `HIFIGAN_COMPOSE_GATED_CURVES`
(formant / breath / tension) and `hifigan_growl`, the synthesis-side fallback of "hear the
original audio": even if the processor must run for other reasons (pitch reference blocks,
child-track formant offsets) it cannot read these curves; (2) breath separation off strips
`HIFIGAN_SEPARATION_GATED_CURVES`. `ClipProcessContext` is constructed in only one place in the
repo, so both gates land here and cover all consumers (`apply_rd_tension` reads tension,
`process_breath` reads breath, mel extraction reads formant), avoiding per-consumer drift.

`HIFIGAN_COMPOSE_GATED_CURVES`: the requirement is "Compose off means the unmodified original
audio". Compose affects four "synthesis" parameter classes (pitch, formant, breath, tension);
pitch is handled by existing decisions (no pitch_edit dispatch / no synthesis trigger) and this
set covers the other three. Volume / pan / dynamics are **mix-level** parameters and
**deliberately not limited by Compose** (plain audio tracks without Compose support them too,
see the DYN note "deliberately does not check compose_enabled" in `pitch_analysis/clip_jobs.rs`); putting
them here would break that. `HIFIGAN_COMPOSE_GATED_GROWL` is a separate constant so the
existing three-curve contract is not changed unintentionally while growl has one searchable
home.

## `clip_breath_active`

The single implementation. Preview rendering (`commands::playback::render_single_clip`) and the
export-side **render cache reuse gate** must both go through it. Two copies drift, with two
unacceptable consequences: a preview miss makes WORLD/vslib run HNSEP inference for nothing;
an export miss reuses the "harmonic (`breath_gain=0`) + independent noise stem" cache product
as the "finished product already mixed by breath_gain inside the chain", silently changing the
exported audio. The criterion matches the preview side word for word: the renderer must be
NSF-HiGAN (switching algorithm does **not** clear `extra_params`, so a stale `breath_enabled`
must not pass) and `extra_params.breath_enabled` true (clip override first, track level as
fallback).

## `common_dyn_curve_for_clip`

The curve may contain `DYN_FOLLOW_ORIG` (-1) sentinel frames meaning "follow the original level
for this frame". This returns the **stored form** (sentinels included). The **audio paths**
(realtime engine / offline export) must first resolve the sentinels into real target levels via
`crate::renderer::common_params::resolve_dyn_sentinels_for_audio` when assembling clips;
interpolating per sample through a negative sentinel drops to silence (click). The display path
resolves them itself at the `get_param_frames` exit with the same semantics.

## `dyn_orig_curve_for_clip`

Written by the background loudness analysis into `TrackParamsState.dyn_orig`; None while the
analysis is not ready, in which case the dynamics gain degrades to 1.0 (equivalent to "follow
the original").

## `processor_bakes_common_mix_curves`

Always false: volume / pan / dynamics are algorithm-independent mix-level parameters applied by
the audio engine's mix stage (realtime `audio_engine/mix.rs`, offline `audio/mixdown.rs`). No
processor may apply them again, or a second gain/pan appears. It stays a function (instead of
inline `false` in many places) so "no processor baking" has one searchable and assertable home.

Inside `vslib_curve_active_for_clip`: only vslib-**specific** parameters trigger pre-render
(the processor writes them into control points). volume / pan / dyn are applied by the mix
stage in real time; changing them must **not** trigger re-synthesis, which is the basis of
"dragging volume/dynamics takes effect immediately" and the core benefit of moving these three
parameters out of the vslib control points.

## `hifigan_effect_flags`

Why centralized: three decision points need it: the external pre-stretch decision
(`processor_should_handle_stretch`), per-segment rendering (`should_process_segment`) and
whole-clip pre-render (`does_clip_need_processor_render`). The three must be identical;
historically each had its own copy and drift produced either "not stretched outside, not
stretched inside" (audio truncated/zero-padded, or played at source rate with changed pitch) or
"parameter greyed out but still audible".

The Compose gate is the core semantics: Compose off means always `false`. The requirement is
"with Compose off, hear the **unmodified original audio**", so breath / tension / formant can
neither take part in synthesis nor **trigger processor rendering**; otherwise the processor
would still run and tension changes would still be audible. Curve stripping is
`gate_hifigan_effect_curves`. Child-track formant offsets
(`active_child_formant_offset_config`) are deliberately not included: they are the child
track's own parameter, unrelated to the root Compose, and callers add them as needed.

## `processor_should_handle_stretch`

Callers must use the same decision before skipping external stretching; otherwise independent
effects such as breath/tension/formant misalign with Compose off ("not stretched outside, not
stretched inside"). The decision does not probe the runtime availability of the synthesis
backend (ONNX session load failure etc.); such failures are covered at render time by
`maybe_apply_pitch_edit_to_clip_segment` falling back to external stretching, keeping this
decision purely static so behavior is predictable and tests deterministic.

## `PitchEditAlgorithm`

An unknown algorithm is treated as the project default algorithm (see
`PitchAnalysisAlgo::effective`). It used to share the WORLD branch with `WorldDll`: with an
algorithm name this build does not know stored in the project, the engine silently switched to
the WORLD vocoder while the UI showed nsf-hifigan.

## `ExportPitchOffsetFrames::voiced`

Which frames have a pitch defined on **at least one side**: `(pitch_orig > 0) || (pitch_edit >
0)`.

It answers "does this frame have a pitch", not "is the offset 0". `offsets` being 0 has two
sources: the frame has no pitch (`false` here), or the user drew the pitch back to the original
or a whole stretch as 0 (`true` here). The export-side unvoiced-frame filling may only touch the
former; the latter is the user's intent.

The definition matches `PitchCurvesSnapshot::is_voiced_at_time` word for word (also
`(orig > 0) || (edit > 0)`); the two places must change together.

Why not `orig > 0 && edit > 0`: a voiced frame that was never edited has `edit == 0` (untouched
by the user, so no offset needed). Judging that way would classify **whole stretches the user
never edited** as unvoiced and fill them with a neighbor's value, adding a pitch shift out of
thin air.

Out-of-range frames are `false`, which is correct: `pitch_orig` may be shorter than the export
window and such frames never had evidence. Do not "fix" them to `true`.

## `compute_clip_export_pitch_offsets`

Total pitch offset inside the clip range (the value source of REAPER take PITCHENV), aligned
frame by frame with rendering (see the consumption point `apply_child_pitch_offset_to_midi`).
No bridging happens here: which frames have "no pitch" is reported faithfully by `voiced`, and
bridging is the job of the layer above (`compute_clip_take_pitch_offsets`); mixing it into this
layer would change the renderer's input as a side effect.

When `pitch_orig` is empty (unanalyzed) it falls back to the `pending_pitch_offset` slice and
marks **all frames "defined"**: with no F0 information no frame can be called "unrecognized",
so filling is an identity transform. The reverse (all `false`) would let filling invent an
envelope on not-yet-analyzed clips.

## `clip_export_frame_range`

Why a separate function: "compute offsets" and "take per-frame level" must land on the **same**
window. Writing `clip_frame_window` twice would sooner or later change the definition in one
place, and "two curves one frame apart" is the hardest class of bug to find; the conversion
itself still has a single source, `frame_grid`.

The window is the frames written by assembly: the start must be `round`. The grid is point
sampled, frame k represents t = k * fp, and `schedule.rs` writes the clip's frame 0 at
`round(start)`. This used `floor`: when the fractional part of `start * 1000 / fp` is >= 0.5
every value read belonged to the **previous frame**, so the exported PIT envelope was 5 ms late
while the parameter editor's reference line was accurate.

## `compute_clip_take_pitch_offsets`

The **single** export-side entry: per-frame offsets + unvoiced frame filling. Why this layer
exists: if the two export call sites (REAPER clipboard / `.rpp`, plugin bridge) each wrote
"compute then fill", one would sooner or later change without the other, and the audible
difference between them is the hardest class to notice. The renderer (`mixdown`) keeps calling
`compute_clip_export_pitch_offsets`: its semantics for frames without F0 is "no transform", and
filling belongs to export only.

`energy` comes from `entry.dyn_orig`, on the **same grid** as `pitch_orig` (the same background
jobs assemble both with the same `frame_grid` window), and only judges whether a long gap is
audible. Pass `None` when missing (unknown, hold) and **never pad with 0**: padding 0 turns
"unknown" into "certainly silent" and long gaps would take the interpolation path.

Conservative direction: `dyn_orig` is the fused level of the whole root track group, not "this
take's level". Judging "is this unvoiced region audible" with it errs conservative (another
clip is loud, so audible, so hold). That is the right direction: better to interpolate less
than to invent an intermediate pitch.

A length mismatch means "unknown": on a partial hit `dyn_orig` is "what is available now"
(`dyn_analysis::assemble_dyn_orig_from_cache`) and may be shorter than the project frame count;
tail frames then have no audibility evidence.

## `take_pitch_fill_policy`

Why one function: the two export paths (REAPER clipboard / `.rpp`, plugin bridge) each
assembling "read config + conversion + environment variables" would sooner or later miss one
step, and A/B tests tell the two sound modes apart through environment variables: missing one
means "the environment variable was changed but nothing happened", the hardest "not in effect"
to debug.

## `maybe_apply_pitch_edit_to_clip_segment`

- The effect-gate diagnostic readout is logged only when the result changes: these four
  booleans are exactly what debugging "breath / tension / growl has no effect" and "the
  reference line does not update" needs. Per-clip per-call logging (1152 lines on site) gets
  eaten by the 8 MiB rotation, which is where diagnostic power regressed when it was removed.
  Edge triggering compresses "every frame is extra=false" to one line and keeps the real flips.
- Backend unavailable (e.g. ONNX session load failure): the processor only returns its input
  unchanged and cannot honor "internal stretch", while the caller already skipped external
  stretching per `processor_should_handle_stretch`. Falling back to external stretching here
  keeps the length right; otherwise audio is truncated/zero-padded at source rate (export) or
  played with changed pitch (realtime).
- vslib uses its own internal analysis (`ANALYZE_OPTION_VOCAL_SHIFTER`), does not depend on a
  WORLD pitch contour and passes absolute target pitch to `VslibSetPitchArray`, so the original
  MIDI curve is not needed. For vslib `get_or_compute_clip_pitch_midi_global` and
  `any_effective_pitch_change_in_range` are skipped and `any_user_edit_in_range` (already
  passed above) alone triggers synthesis.
- The fan-out is serial on purpose (do not turn it into rayon parallelism). It was evaluated to
  parallelize L/R to shorten true-stereo render time, but the precondition did not hold: the
  inference sessions of all three ONNX models are **one shared `Arc<Mutex<Session>>`**
  (`SHARED_SESSION` in `nsf_hifigan_onnx/session.rs` / `hnsep_onnx.rs` / `fcpe_onnx.rs`), and the
  HiFiGAN chunk cache and the HNSEP separation cache are global `Mutex`es. ONNX inference is
  the bulk of this chain's time, so two lanes only contend on the same session lock and the
  wall-clock gain is near zero or negative. More importantly the risk is asymmetric: the WORLD
  path enters the WORLD C library, whose reentrancy cannot be verified from this project, and a
  wrong guess is **silent audio corruption** rather than an error. True-stereo speedups go
  another way: fold fake stereo ("mono content mixed into two channels") to mono at import (see
  `crate::channel_policy`), so `fanout_channels` is always 1; lossless for such material and
  needs no concurrency. For effectively mono sources (mono, MonoMix / MonoLeft / MonoRight) the
  two planes are identical, processed once and copied, bit-identical to the old implementation
  (take the left channel and copy), so mono workflows have zero CPU/memory regression; with an
  unknown `source_channels` (old project takes) it is treated as mono.
- Curve gating when the separation switch is off: the requirement is "switch off means breath
  and tension do not take part in synthesis". UI greying or decision-side checks are not
  enough: what really applies tension is `renderer::chain::HiFiGanStage::apply_rd_tension`,
  which reads `cc.extra_curves["hifigan_tension"]` directly, and `process_breath` reads
  `breath_gain` directly; neither looks at the switch. If the two curves are not dispatched the
  processor **never receives** them, so no matter its internal logic they cannot take effect
  and the separation path is not triggered (no HNSEP). This is the one place where
  `ClipProcessContext` is constructed, so stripping here covers tension and breath (and future
  consumers) at once, avoiding the drift of "each consumer judging on its own", a lesson this
  project already learned from "thought there was a single implementation, there was a
  second". Performance: the common case (Compose on, nothing to strip) returns a borrow with
  zero clones.
- The channel declares which of the clip's N parallel units it is before `process()`: the
  processor reports progress (mel chunk / WORLD synthesis block) with only this channel's chunk
  count as the denominator and cannot see the fan-out multiplier. Without this scope the two
  channels would each report 0 to 1 as the clip's completion and the status bar would run
  twice (0% to 50% to 100%, then 50% to 100%). The formula folding them into clip-level
  progress is in `renderer::progress`; this layer only declares the fact.
- Sanitize before writing out (the `seam.rs` contract): vocoder STFT/ISTFT and ONNX inference
  both have paths that produce NaN (division by 0, log(0), non-finite weights); sanitizing
  uniformly before writing out is better than hoping every upstream path guarantees finite
  values. The realtime mix path (`audio_engine/mix.rs`) already does this; this offline merge
  path did not, and one NaN would enter the memory cache, the disk render cache (hit again
  after restart) and the export (the MP3 encoder is not NaN-safe) at the same time. Semantics
  are identical to the realtime path: non-finite to 0 and clamp to [-1, 1].
