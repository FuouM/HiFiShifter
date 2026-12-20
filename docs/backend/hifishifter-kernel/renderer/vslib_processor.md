# vslib_processor.rs

Source: `backend/hifishifter-kernel/src/renderer/vslib_processor.rs`

`VslibProcessor`: the native whole-chain processor based on VocalShifter vslib, compiled only with
`feature = "vslib"` (VocalShifter is Windows-only).

vslib natively supports:

- time stretching (Timing control points, no external Signalsmith Stretch needed);
- formant shift (`formant_shift_cents`);
- breathiness;
- synthesis modes (`SYNTHMODE_M` / `SYNTHMODE_MF` / `SYNTHMODE_P`).

It does **not** consume volume / pan / dyn: these are algorithm-independent mix-stage parameters,
always applied by the mix stage of the audio engine (see `renderer::common_params`).

## `VslibRenderer`

`Renderer::render()` is never called on the vslib path (real synthesis goes through
`VslibProcessor::process()`). Only `id()` and the other required methods are implemented, to
make sure `get_renderer(VocalShifterVslib).id()` returns "vslib" and not "world"; otherwise the
cache key would collide with world and vslib would forever hit old world cache entries.

## `vslib_temp_dir`

The vslib DLL opens files through the Windows ANSI API (CP_ACP). If `%TEMP%` contains non-ASCII
characters (for example a Chinese user name) this fails with `VSERR_WAVEOPEN=4`. Strategy in
priority order:

1. `%TEMP%` already pure ASCII: return it (a `hifishifter/vslib/` subdirectory);
2. get an 8.3 short path (pure ASCII) via `GetShortPathNameW` and return it;
3. the Windows system temp directory (write-verified) as a fallback;
4. the original `%TEMP%` (last resort, vslib may fail).

## `VslibProcessor::process`

- Step 2b: set the project sample rate before `VslibAddItemEx`, otherwise `VSERR_FREQ=6`. A vslib
  project defaults to `sampFreq=0`, and the internal analysis frequency computation fails
  without an explicit WAV sample rate.
- Step 3: `nnOffset=36` (C2, about 65 Hz) and `nnRange=60` (5 octaves up to C7) cover the whole
  vocal MIDI range: C2 covers bass/baritone, C7 soprano. The earlier `nnOffset=48` (C3) missed
  most male fundamentals (male F0 can be as low as C2 to E2).
- Step 6 (removed `VslibSetPitchArray`): the old step 6 wrote pitch in bulk with
  `VslibSetPitchArray`, which together with the per-control-point `VslibSetCtrlPntInfoEx2` pitEdit
  writes of step 7 was a double write. The DLL's internal synthesis engine data became
  inconsistent and it crashed with an access violation. Only the per-control-point writes of step
  7 remain, the standard approach recommended by the official `sample1.c`.
- Step 7: pitEdit + pitFlgEdit are written per control point as in the official `sample1.c`, so
  pitch edits always take effect. `cp2.volume` / `cp2.pan` are **not** written: volume / pan / dyn
  are algorithm-independent mix-stage parameters. Older versions baked them here, which required
  the two special cases "does not work when Compose is off" and "the mix stage must skip it"; both
  were removed.
- Control points are on the **source-audio time axis** (vslib stretches itself, see the Timing
  step), while the formant/breathiness curves, like `pitch_edit`, are indexed by timeline time.
  They must be divided by `playback_rate` to map back to the timeline before sampling (same
  conversion as the pitch branch). Forgetting it misplaces the curves for rate != 1: a formant
  shift drawn at 10 s would act at source 10 s (timeline 20 s).
- Step 8: `VslibAddTimeCtrlPnt` takes `time1`/`time2` in samples (see the vslib documentation).
  `time1` = original total samples (before editing), `time2` = `time1 / playback_rate` (after).
  `playback_rate > 1` compresses (`time2 < time1`), `< 1` stretches. A failure here does not abort:
  later steps can still produce pitch-shifted audio without stretching.
- Step 9: `VslibGetMixSample` returns frames per channel, the same unit as `VSITEMINFO.sampleOrg`,
  independent of the output channel count. `catch_unwind` catches **Rust panics** (turned into
  `Err`). SEH hard exceptions (ACCESS_VIOLATION etc.) are **not** caught and still terminate the
  process; the wrapper only ensures that a panic in our wrapper code does not take down the render
  thread, not that any DLL exception is recoverable (same constraint as the C-level SIGSEGV note in
  `vocoder_ort_session.rs`).
- Step 10: the only documented output mode of vslib is `channel=2` (see `sample1.c`). The `size`
  argument of `VslibGetMixData` is frames per channel, the same unit as the `VslibGetMixSample`
  return value; vslib converts `size x channel` to the number of i16 actually written. The buffer
  therefore needs `mix_frames * 2` i16, but only `mix_frames` may be passed as `size`. Passing
  `mix_frames * 2` makes vslib write `mix_frames * 4` i16: an out-of-bounds heap write and heap
  corruption.
