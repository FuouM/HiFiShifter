# mix.rs

Source: `backend/src-tauri/src/audio_engine/mix.rs`

Realtime mixing of the snapshot clips into the output scratch buffer: automation sampling
(volume / pan / dynamics), fades, freeze / resume handling and RT fault codes.

## `SNAPSHOT_XFADE_MS`

Why time-based and not a fixed frame count: 256 frames are only 5.8 ms at 44.1k and shorter still
at 48k. Old and new renders can differ in DC / phase / gain (inevitable when re-rendering after an
edit); a fade too short cannot hide it, and the leftover step is a click. 20 ms flattens such
differences and is still short enough that "two layers stacked" is not audible.

## `WAIT_RAMP_MS`

A hard cut to digital silence when not ready is a textbook pop, and exactly the loudest kind of
the "noise every 6 s" reports. A short fade-out finishes the **already played content**, and the
same length is used for the fade-in on resume.

## `hold_tail`

Why keep this short tail: a freeze must not cut to silence abruptly. Ramping the just-played tail
to 0 once is the standard "stop de-click" technique. It is **not** stale playback: the position
does not advance, and the pre-edit snapshot is never used. See the freeze branch of
`mix_into_scratch_stereo`.

## `RtFault`

The cpal stream-error callback and the `catch_unwind` panic branch both run on the **audio
thread**. A direct `log::error!` there would take the global log rate-limit lock, then the stderr
lock, and write a pipe; this path runs exactly when audio is already in trouble, and once the tee
thread blocks and the pipe fills, the audio thread is dragged along, amplifying one fault into a
hang. So the callback **writes a single atomic only**, and strings and I/O are left to the meter
thread (which exists for that, see the note on `TrackMeterBus` at the top of the module).

## `RtFault` registration

Audio thread: no allocation, no lock, no I/O; one atomic write. The meter thread takes the code
and clears it, so one fault produces one log line.

## `sample_automation_curve`

Out-of-range semantics = hold-last. This mirrors the render side's
`renderer::chain::sample_curve_at_abs_sec`: both process the same `breath_gain` curve (preview
through this function, export through the chain one), so the out-of-range semantics must agree,
or the preview holds the last value while the export snaps back to the default gain. It is
`pub(crate)` because the consistency test of `renderer::chain` calls it across modules.

## `dyn_gain` sampling

Semantics: `gain = target level / max(original level, silence floor)` (both in the ratio
domain), with three kinds of protection:

- **curve absent** -> 1.0 (the track group does not use dynamics at all);
- **original baseline absent** (analysis not ready) -> 1.0, never invent a gain;
- original below the silence floor -> denominator clamped to the floor, gain **bounded** (no
  amplification of content-free frames); attenuation / silence still apply (see
  `compute_dyn_gain`);
- target is the `DYN_FOLLOW_ORIG` sentinel -> 1.0 (**defensive fallback**: on the normal path the
  curve is resolved at assembly time, see `resolve_dyn_sentinels_for_audio`, and the engine
  should no longer see sentinels).

Sampling rules are identical to volume/pan (`sample_automation_curve`, out-of-range clamped to
the last value), so the three align on one timeline.

The DYN-specific sampler falls back to the "follow original" sentinel when out of range, instead
of holding the last value; otherwise the last target level the user drew would be held to the end
of the curve and impose one target level on all later audio frame by frame (last-point
pollution). With a missing (or empty) baseline no gain may be derived: the sampler's fallback
default is only a placeholder, and computing target / fallback with it yields an invented gain
(once seen as max gain). The baseline fallback is 0.0 = "no baseline data for this frame"
(denominator side, same name but a different domain from `DYN_FOLLOW_ORIG`). It must not be
`DYN_SILENCE_FLOOR`: that would let "no data" frames be read as content-free, so any target above
-60 dBFS is read as an amplification request and rejected, and the curve silently stops working
at baseline gaps.

## `LiveGainRampState::gain_at`

Mid-ramp target change semantics: a new target arriving while a ramp is running (remaining > 0)
does **not** interrupt the current segment. The current 5 ms segment finishes (landing on the old
target), and the next frame starts a new segment from there toward the new target. So the delay
before a target change takes effect is at most one 5 ms segment, inaudible when dragging;
`remaining` is kept across blocks, so the total time is not stretched by block splitting.

## Fade-out in the mix loop

Fade-out (endpoint lock + content-exhausted shrink):

- Endpoint lock: the last frame of the N-frame range (the clip's last frame) has progress exactly
  1, so the gain is exactly 0. The old formula `1-remain/N` left the last frame's progress at
  1-1/N, which for "slow then fast" curves (e<1) leaves a gain step of order (1/N)^e: a click.
- Content exhausted: a deeply stretched clip (playback rate 0.3..0.5) stretched beyond its source
  window runs out of source content before or inside the fade zone (`sample_clip_pcm` returns
  None). Silencing then would hard-cut at high gain regardless of curve shape. The fade range
  shrinks to `[E-N, L]` (E = content end), and after E the last frame is held and decays by the
  fade gain, with no step anywhere.

Fade application is centralized in the kernel's `fade_curves::ClipFade` (frame-center fade-in,
endpoint-locked fade-out, content-exhausted shrink), bit-identical in source with export
(`mixdown.rs`), so drift of the "preview != export" kind is structurally impossible here.
Per-frame constants are built once outside the loop.

The content-exhausted criterion must share its source with `fade_zone_start`: both read the
**effective** fade-out (`fade_out_frames`, including the live drag override). Previously this read
the persistent `clip.fade_out_frames`; dragging the fade to 0 live then held the last frame at
full gain (constant offset), and dragging a fade out live while the persistent value was 0 hard
cut at high gain (a click).

## `mix_into_scratch_stereo`

Wait in place for render (Case A + Case B unified): the engine snapshot is the single truth and
the callback is a **pure function** of it:

- window not ready (a Clip covering the position is still rendering) -> freeze: keep
  `is_playing`, do not advance the position, output silence, and drop the xfade source; stale
  pre-edit content is never played during the wait;
- window ready -> advance and sound normally.

So releasing the wait needs no active signal: the render thread publishes the result to the
engine (`RenderedClipsChanged`), the worker swaps in a new snapshot, and the next audio block
passes this check automatically, so playback starts or continues. This is equivalent to
"render first, then start when background pre-render is off", without blocking and without the
user pressing play again.

Never hard-cut to digital silence: `scratch` is already all zero (an unready window is not
mixed), so returning directly is a full-scale jump, i.e. a pop. The **tail already played in the
previous block** is ramped to 0 over 5 ms before returning; on resume `apply_resume_fade_in`
fades in symmetrically. This is not "playing stale content": replaying only the few milliseconds
just played and ramping them to 0 is the standard de-click-on-stop technique; the position does
not advance and the pre-edit snapshot is never used.

The old "fade-from snapshot ready while the current is not: play stale content and advance"
branch became unreachable with unconditional freezing and was deleted.

Diagnostics: the output must be silent while diagnostics run (see the module notes of
`hifishifter_kernel::diagnostics_busy`). Zeros are already written by the fill/resize above; only
the position advance is added, **without stopping the clock**: the playhead keeps moving and the
user sees "no sound" rather than "stuck". The advance must go through the same
`advance_playback_position`, or the position jumps after diagnostics end.

Fade lengths are converted from **time** (see `SNAPSHOT_XFADE_MS`), not a fixed frame count:
256 frames last differently at different device sample rates, and are shorter at 48k.

The final sanitizing step (NaN / +-Inf, clamp to [-1,1]) must be here: `clamp11` uses
`f32::clamp`, which returns NaN for NaN (neither panics nor sanitizes). One NaN leaking to the
device buffer on the realtime output path is a full-scale pop, and both the vocoder's
STFT/ISTFT and ONNX inference have paths that can produce NaN. Placed after mixing and the
metronome, it covers all three output formats (f32/i16/u16).

The u16 silence uses the same constant (32768) as the normal silence path: the panic-recovery
path using `u16::MAX/2` (= 32767) would produce an audible 1 LSB step at the switch.
