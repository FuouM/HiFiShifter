# curve.rs

Source: `backend/hifishifter-kernel/src/pitch_analysis/curve.rs`

The clip reference pitch curve: emit decision and key, and the trim / resample math that maps
the full-source curves onto a clip's visible interval. Moved here from the former
`pitch_clip.rs`.

## `ClipPitchCurve`

The reference pitch curve of a clip (the one pushed to the frontend to draw the reference
line).

Why it lives in the kernel: App and plugin both send the same curve, and the math of "trim to
the clip window + resample" exists only once (`trim_and_resample_midi`). Previously the two
implementations lived in the App's engine and the plugin; the plugin one simply did not exist,
so the plugin never had a `clip_pitch_data` event, the reference line depended on the frontend
fetching it, and it disappeared permanently after one move.

`source_window_sec` says **which part of the source this curve describes**. The frontend uses
it to decide whether the curve still belongs to the clip's current window: moving a clip does
not change the window (the curve is still valid, only drawn elsewhere), while trim / stretch
changes the window (the curve must be refetched). Without it the frontend could only compare
`curveStartSec`, which is a **project position**: any move would judge it stale, exactly the
reported "reference line disappears after moving".

## `clip_pitch_data_needs_emit`

Why the criterion is the "visible window" and not the "source file": the curve is pushed after
trimming + resampling to `[start_sec, start_sec + length_sec)`; if any part of the window
changes, the old curve no longer corresponds to this clip.

The old implementation split this into three inline criteria and missed two classes:

- **creation** (the right half of a split): `old` being `None` always skipped, and a content
  cache hit does not go through the `ClipPitchReady` callback, so it never got a curve;
- **`length_sec` only** (Loop split): not among the four compared items, so the left half kept
  the curve from before the split, which was **longer than the clip**.

Why bitwise equality rather than a tolerance: this asks "did the user touch it", not "are the
values practically equal"; the persisted values are exact and the optimistic values of
intermediate frames do not pass this path.

## `clip_pitch_emit_key`

Why a hash and not a field-by-field comparison: the comparison list exists once (right
there), but the consumer needs "has it changed compared to the last push", so it must keep the
previous state at hand. Keeping the whole `Clip` would keep every clip's waveform preview and
MIDI content resident (tens of MB for 52 clips); keeping a `u64` costs nothing.

## `trim_and_resample_curve`

The math of `trim_and_resample_midi` is independent of the parameter kind (trim window, Loop
wrap, reverse anchoring, leading silence, resampling by rate), so this delegates directly and
only provides a semantically correct name, avoiding a misleading "midi" in the level analysis.
A **single implementation**; do not copy it elsewhere.

## `trim_and_resample_midi`

Slice end: at rate about 1 it must be exactly `target_frames` frames. The consumption window
is `[src_start, src_start + len x rate)` in the source domain, which at rate = 1 is exactly
`target_frames` frames. Using `round(source_end_sec / fp)` for the end gives `target_frames
+/- 1` when the fractional parts of the two ends cross 0.5 in opposite directions, and
`resample_curve_linear` then scales **the whole curve** linearly by one frame: relative to
`pv.orig` (a frame-by-frame point mapping) the curve drifts along the Clip, more and more
towards the Clip end (5 ms, visible when zoomed in). The audio itself is a frame-by-frame point
mapping, and aligning to the audio is the correct solution.

Time-stretch ratio validation: `trimmed.len() / target_frames` is the **time-stretch ratio**:
how many source frames are in the window versus how many frames are laid out on the timeline;
their quotient must equal `rate`. Any systematic deviation appears as "pitch right, duration
off", hard for the ear to localize, but provable with one number. A deviation of 8.8% was seen
on site (`rate=0.92` with a window computed as forward); every log line was "normal" at the
time and nothing said the two numbers did not match.

The final trace probe is not warn: it fires per clip and per render pass and is not an
anomaly; warn would format 8 values and flood the log on every render. The CLAMP / MISMATCH
above are the real anomalies (kept at warn).

## `assemble_nonloop_pitch_from_window`

Must also clamp to the curve length: the window end may legally pass the cache end (the editor
allows extending a Clip without bound beyond the media, and that part must be silent). The
earlier test only compared `idx >= win_end_frame`, so with "window out of range + index
between win_end and the cache end" it indexed out of bounds: the curve upper bound must take
part in the decision, otherwise this is a certain panic (panic=abort in release, the whole
application crashes).

History: the pitch path hid most scenarios with the caller's `window_crosses_media`
pre-check, but it still fires as soon as the window end exceeds the cache length and the curve
is shorter than `win_end`; the DYN level curve length does not necessarily equal the pitch
frame count frame by frame, so this path was hit often.

The upper bound must be the **unrounded** window end: the consumption window is
`[win_start, win_end)` and sample target-1 of the output still maps to a source coordinate <
win_end; rounding `win_end` first and then comparing would judge **the last legal sample** out
of range and zero it when the fractional part is < 0.5. Symptom: one frame (5 ms, about 17 px
zoomed in) missing at the Clip end, exactly the tail the user stares at.
