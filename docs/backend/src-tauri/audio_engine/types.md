# types.rs

Source: `backend/src-tauri/src/audio_engine/types.rs`

Data types used inside the device layer (cpal stream / snapshot).

## Boundary with the kernel

The command vocabulary (`EngineCommand` / `StretchKey` / `AudioKey`) moved to
`hifishifter-kernel`: the kernel worker has to post commands to this side, and the kernel knows
nothing about Tauri, so those types must be **plain data**. This file only re-exports them, so the
paths `crate::audio_engine::types::EngineCommand` and `super::types::EngineCommand` stay
unchanged.

What stays in this file is **device-layer specific**: `StretchJob` (carrying the `AppHandle` for
emitting), `EngineClip` / `EngineSnapshot` / `ResampledStereo` / `TrackMeterValue`.

## `EngineClip::loop_anchor_frame`

Loop (looping source) mode wraps modulo the **whole src buffer** (the complete media file).

With `Some(anchor)`, the sample position for consumed frame count `src_frame` is
`floor_mod(anchor ± src_frame, src.frames)` (+ forward, - reversed). The anchor is the point where
the Clip enters the media: forward = `source_start_sec`, reversed = `source_end_sec` (consistent
with the existing non-Loop reversed convention of "play downward from the end", so the visible
content stays continuous at the moment Loop is enabled). In this mode `src_start_frame` /
`src_end_frame` do not take part in the wrap math.

`None` keeps the old semantics: out-of-range is silent (`repeat` is kept only as a compatibility
switch).

## `EngineClip::dyn_curve`

The dynamics (DYN) target level curve, together with `dyn_orig_curve`, yields the per-frame gain
`target/original` in the audio callback / mixdown (see `common_params::compute_dyn_gain`).

**Sentinels have already been resolved into real target levels before entering the engine**
(`common_params::resolve_dyn_sentinels_for_audio`): the engine interpolates between adjacent
frames per PCM sample, and a curve containing a negative sentinel would sweep through 0 (0 = drawn
silence) at the "sentinel / drawn" boundary, producing a one-frame-wide dropout. After resolution
the curve holds no negative values, and the gain of undrawn frames is still exactly 1.

## `LiveGainFrame`

Why absolute gains are stored per clip index: the audio callback does a single array index; it
need not parse layers, look up strings or compute ratios on the RT thread. `snapshot` is used for
`Arc::ptr_eq`: after the snapshot is replaced, the old frame is invalid automatically, so the
gains of an old gesture are never applied to a new snapshot.

## `LiveGainRampState`

Why preallocated: the audio thread must not allocate. `current` / `step` / `remaining` are built
once at stream creation up to `MAX_LIVE_GAIN_CLIPS`; when the project's clip count exceeds the
capacity, `enabled=false` and the target value is used directly (better no ramp than growing
buffers on the RT thread).
