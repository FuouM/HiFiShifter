# dyn_analysis.rs

Source: `backend/hifishifter-kernel/src/pitch_analysis/dyn_analysis.rs`

Original-level baseline (`dyn_orig`) of the DYN (dynamics) parameter: assembly and scheduling.

## Semantics

`dyn_orig(t)` is "the original level of this track group at this moment", expressed as a
**ratio** anchored at **digital full scale**: `1.0` = 0 dBFS, `0.5` = -6 dBFS, `0` = silence.
The anchor matches a DAW peak meter exactly: -4.7 dB measured elsewhere is 0.582 here, nothing
else. (A historical implementation normalized the baseline to the 99th percentile, redefining
1.0 as "the loudest passage of the group", so 0.582 was read as 1.126: the unit was silently
swapped.)

Render gain = `compute_dyn_gain(target, original)`: the user draws an **absolute target
level** (same unit as VocalShifter's DYN).

## Physical level definition (what "target 1.0" means)

The mix chain (`audio_engine/mix.rs`) computes per clip
`out = raw x (vol x dyn x pan) x (clip_gain x fade)` and sums. The group signal scaled by the
dyn gain g is therefore `sum(raw_i x (clip_gain_i x fade_i))`. To honor the target level
exactly, the baseline must describe **that signal's level at the point where the dyn gain
applies**:

```text
per clip: analyze_clip_pitch_and_level (decode once -> per-frame peak of the full source audio)
     |  map_clip_curve (window/Loop/reverse/rate mapped to the clip's visible interval)
     |  audible_i(t) = level_i(t) x clip_gain_i   (fade is only an inclusion threshold, see below)
root curve: level(t) = sqrt(sum(audible_i(t)^2))   (energy-domain fusion)
     |  dyn_orig = clamp(level, 0, DYN_ORIG_MAX)   <- no normalization, absolute level
```

Three deliberate decisions:

- **Absolute anchor (no normalization).** Any "divide by the loudest passage" normalization
  strips the ratio of absolute meaning and no longer matches DAW numbers. The only benefit of
  normalization (curves always within 0..1) is far less important than "drawing 0.582 is
  -4.7 dB" being verifiable.
- **Includes static clip gain.** The user hears it as part of the loudness. Otherwise "draw
  1.0" on a track with clip gain 0.5 would only reach half the reference level (target
  semantics broken), and the dashed baseline would live in a different domain from the
  waveform display (which includes clip gain) and could not be compared.
- **Excludes fades.** Fades are structural short-time envelopes. Leaving them out of the
  baseline means "flatten a crescendo/fade-out" does not erase the fade itself: fades apply
  frame by frame **downstream** of the dyn gain. The fade weight is only used to decide
  whether a frame is audible (= 0: leading silence / beyond the clip end -> not included).

Note: this is **deliberately not shared** with `clip_weight_at_frame`, used for pitch fusion.
Weighting pitch by gain x fade is a heuristic ("loud clips dominate the pitch estimate");
level fusion is a physical quantity, and weighting would break the definition above. (An
earlier implementation that used gain/fade as weights cancelled a single clip's gain in the
weighted mean and underestimated the baseline in overlaps by sqrt(N); both were fixed.)

## Relationship to other modules

- Reuses the per-clip cache of `pitch_analysis::cache` (`CachedClipPitch::level`); no extra decoding.
- Reuses the scheduling entry of `pitch_analysis::schedule` (the same background jobs produce
  pitch and level).
- The product is written to `TrackParamsState::dyn_orig`, exposed to the mix layer by
  `pitch_editing::dyn_orig_curve_for_clip` and to the frontend (dashed baseline) by
  `commands::params`.

## `DYN_ORIG_MAX`

Pure safety cap, expresses no value-range semantics. The baseline is an absolute level: one
clip at full scale with gain 4.0 already reaches 4.0, overlapping clips more. It only blocks
non-finite/absurd values so that, as a **denominator**, it cannot push the gain to 0 or NaN.

## `assemble_dyn_orig_from_cache_with_gains`

Why per-clip gain overrides exist: while dragging an item/take gain, auditioning must
recompute dyn_orig with the **new** item x take gain. Otherwise the drawn absolute DYN target
is divided by the old baseline once, and again on release, so it sounds right while dragging
and jumps on release. The override table is built on the worker thread only; the audio thread
never looks it up.

## `assemble_dyn_orig_from_cache_with_gains` clip traversal

Why a lookup table instead of walking up the chain per clip: `resolve_root_track_id`
allocates a String per hop along the parent chain and scans `tracks` linearly; that is
O(clips x tracks) string work on the timeline update path (`engine.rs:1132` has the same
note). `root_track_map` builds the table once in O(tracks) and the loop only looks up, as in
`snapshot.rs` / `engine.rs`.

`in_root` matches `resolve_root_track_id`: an empty id belongs to no root; an unknown id (not
in `tracks`) is its own root. It returns bool instead of `Option<&str>` because the map value
and the argument have unrelated lifetimes.

## `maybe_schedule_dyn_orig`

Why it takes `&Mutex<TimelineState>` instead of the host's `AppState`: it only needs "lock the
timeline and mutate it + send one command to the device layer". Taking `AppState` would drag
the whole app-layer container (Tauri handle, waveform cache, recording session...) into the
kernel; `&Mutex<TimelineState>` keeps it minimal and commands go through [`crate::host`].

Why the background analysis is submitted here: earlier this function only assembled and never
submitted a job, so the first time the dynamics panel opened it waited forever for an analysis
result (baseline stuck at the placeholder value). The submit must happen outside the lock: the
command layer's call site already holds the timeline lock and `std::sync::Mutex` is not
reentrant.

Why events go through `crate::events::events()` instead of the host's `app_handle` +
`tauri::Emitter`: the latter was the last place a kernel module could not live without Tauri
(design section 4.3, category 1).

## `build_root_dyn_key`

Members are decided by the projection: the membership predicate has a single copy
(`audible_source_projection`); this function no longer iterates clips itself, so there is no
second "filter by root" implementation that could diverge.

Version tag: the baseline moved to **absolute level** (no normalization) with per-frame peak
semantics, so baselines hit by an old key are products of the old definition and must be
reassembled once.

Why membership matches assembly: the key used to iterate **all** clips (including muted ones
and sourceless placeholders), while assembly only iterated "has source and not muted". A
display layer with one extra sourceless placeholder then flipped the key every round while the
baseline content did not change by a single byte: the same self-excitation mechanism as the
pitch one (defect L). Membership changes (mute toggles, placeholder add/remove) still change
the key because the set itself changed; when the set is unchanged the key is no longer dragged
by unrelated clips.

Both gain layers enter the key separately: a change in either must invalidate the cache. Raw
values are hashed so `clamp_gain` cannot fold a negative take gain into 0.
