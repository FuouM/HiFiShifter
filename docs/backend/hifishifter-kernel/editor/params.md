# params.rs

Source: `backend/hifishifter-kernel/src/editor/params.rs` (re-exports) and `params/{defaults,read,write,restore,mix_convert,binary_codec}.rs`

Parameter commands shared by the standalone app and the plugin. `checkpoint` controls only undo;
a successful write must still record project dirty. The file holds the parameter-frame read/write
entries, restore, the volume <-> dyn conversion and the "lock parameter line" stretch mapping.

## `get_param_frames`

- Probe line: the per-fetch log is a probe, not a warning. It answers "which span did the UI just
  fetch" and is a development readout. At WARN it once took 850 lines of a field app log (5,734
  WARN lines in that file, 15%), burying real warnings, so it is DEBUG now. The probe switch
  (`probes_enabled`) is kept: turn it on to see each fetch.
- Pitch is re-read after scheduling: the scheduling entry rewrites this root's original-line state
  **synchronously** (a partial hit, geometry changed but content did not, marks it Stale at once;
  a full hit marks it Ready at once). The earlier `entry` snapshot was taken **before** scheduling,
  so answering `orig_state` from it would report "just went stale" as "still fresh", which is the
  user's "after a stretch the dashed line looks unmoved". Curves are unaffected (Stale keeps the
  curve), so re-reading changes only where the state comes from, not any value.
- `frame_count` comes from the UI (u32). A huge value would make the three output Vecs preallocate
  and fill per frame (u32::MAX is about 50 GB; allocation failure aborts the process). Semantics
  are kept: reads beyond the project frame count still return defaults (the returned length is not
  cut). A legal request covers at most "the whole project +- edge smoothing", so a fixed margin
  beyond the target is the preallocation bound: legal windows are frame-identical to the old
  behavior, and absurd values are blocked.
- Truncation must announce itself (`ParamFramesPayload::truncated`): when the frontend gets fewer
  points than it asked for, it cannot otherwise distinguish "server truncated" from "this span has
  no data". It is also logged: truncation is the cap against a malformed `frame_count` and normal
  reads never hit it, so a real hit is the only clue to "why this span cannot be fully drawn".
- DYN: `orig` is the original-level baseline (dashed) and `edit` the user's target level. The
  `DYN_FOLLOW_ORIG` (-1) sentinel in the curve is resolved to the real baseline value **at the
  exit**, so the frontend never sees negatives and draws / smooths / quantizes it like an ordinary
  0..4 curve. Frames no clip covers have no sound, so both land at 0
  (`common_params::DYN_NO_CONTENT_LEVEL`); the same while analysis is not ready.
- Sentinel bitmap: batch operations (smooth / quantize / average / drag commit / copy-paste) work
  as read-transform-write-back. Without sentinel information they would materialize **unset
  frames** as explicit baseline values: the audible result is unchanged now, but when the baseline
  is re-analyzed later those frames no longer follow it (loudness drift). A `with_sentinel` caller
  receives a per-frame "is unset" bitmap and writes sentinel frames back as the sentinel (pitch's
  0 sentinel already follows the same convention in drag). The bitmap shares its source with the
  target-level resolution (single judgment: `common_params::dyn_frame_is_unset`); diverging would
  make write-back materialize unset frames as explicit target levels.
- Asking for dyn means the dynamics panel is showing this track group, so the request also
  registers that state. This makes the background compute the original level even when "the panel
  is open but the user has not drawn yet" (the dashed baseline and dB waveform need it), and it
  does **not** depend on `compose_enabled`: dynamics is a mix-level parameter.
- The edit bitmap is judged from the same source as the value (pitch 0 sentinel, dyn -1 sentinel,
  extra the parameter default) and never inferred from orig/edit differences, which would
  materialize the original.
- The three-state original-line status is derived at the read boundary
  (`crate::editor::pitch_ledger`) from (curve, content key, layout key, current layout), so no
  "forgot to maintain" field exists; `geometry_signature` is the current layout key, the same
  value `baseline_for` compares.
- The provenance key is None except for dyn. It uses `dyn_orig_source_key` (written on every
  assembly) rather than `dyn_orig_key` (written only on a full hit): the latter is empty on a
  partial hit although that baseline's geometry can still be answered.

## `resolve_extra_curve_pad_value`

What to fill when a parameter has "no data" (range fill, shift padding, out-of-range frames
requested by the frontend). It differs from `resolve_extra_curve_default_value` only for `dyn`:
its descriptor default 1.0 means "flatten to the reference level" (a real action), while "no data"
must express "follow the original". See `common_params::automation_curve_pad_value`.

## `resolve_param_reference_value`

The write-path reference value is the pad value: for `dyn` the "follow original" sentinel (-1), not
the descriptor default 1.0, which would read no-data frames as "flatten to the reference level".

## `set_param_frames_legacy_body`

- `present == false` means "no user target on this frame": pitch / tension return to 0, dyn /
  extra return to their default sentinels. Old values and baseline are never materialized.
- Volume: multiplicative gain clamped to the descriptor range 0..2 (+-6 dB); negative values are
  meaningless and clamp to 0.
- Dyn: a positive value is the target level (0..1 ratio, see `common_params::DYN_PARAM`); any
  negative value converges to the "follow original" sentinel, and the frontend must not write
  intermediate values like -0.7 because only the sign matters. The upper bound must match the
  descriptor range (0..1) exactly. The write path once clamped to 2.0 independently, so the
  frontend could draw targets above 1.0 while the descriptor, conversion and axis scale all use
  0..1, giving one curve different meanings on different paths. The descriptor is the only source
  of the bound, and this code reads it from there.
- Lock ordering: release the timeline lock before calling the path that locks **again**.
  `std::sync::Mutex` is not reentrant: `entry` borrows from `tl`, so the guard lives until the
  function returns, while `maybe_schedule_dyn_orig` internally takes `state.timeline().lock()`.
  Calling it while holding the guard is a same-thread double lock and hangs forever (the user's
  view: "crash after drawing a dyn line"). That is why it is called outside the lock rather than
  passing `root` in.
- Writing dyn may have just satisfied the baseline's assembly precondition (for example the user's
  first dyn line), so it triggers assembly/scheduling to let the user hear the right result
  instead of the 1.0 placeholder.

## `restore_param_frames`

Without an original value there is nothing to initialize to: writing 0 for a missing `pitch_orig`
would zero the whole line (the user sees "click initialize and the line drops to the bottom"), so
the current value is kept until the baseline arrives. "Initialize" means dropping the explicit
target and returning to the 0 sentinel; readers fall back to `pitch_orig` automatically instead
of baseline values being written into the user's edit layer. For dyn it means returning to the
original (write the sentinel), not writing the descriptor default 1.0: that flattens the whole
span to the reference level, a loudness jump no user clicking "initialize" wants.

## `convert_mix_frame_value`

Why baseline compensation is needed (equivalence derivation): the final rendered gain is
`out = in x volume(t) x dyn_gain(t) x ...` with `dyn_gain = target level / original baseline`.

- **volume to dyn**: to satisfy `1.0 x (target/orig) = v` it must write `target = v x orig`. Moving
  `target = v` directly gives `v/orig`, which is not equivalent.
- **dyn to volume**: to satisfy `vol = target/orig` (a sentinel frame has target=orig, so vol=1.0,
  automatically right). Moving `vol = target` directly is not equivalent either, and it would
  materialize "unset" sentinel frames as explicit baseline values, changing their loudness out of
  thin air.

Frames without content: when `orig < DYN_SILENCE_FLOOR` (-60 dBFS) the backend gain is always 1
(never amplify frames without content), so the reverse conversion writes `vol = 1.0` ("no change")
rather than a huge `target/orig` quotient. The threshold is far below usual content levels, so
quiet passages of real material (-34 ... -55 dBFS) still convert and are not mistaken for
"protected frames".

Clamping: results outside the target parameter's range are clamped to it; the equivalence break on
clamped frames is known and accepted (it only happens for extreme value combinations). That is the
source of the asymmetry between the two directions:

- dyn range is 0..1 (`> 1` clips and is meaningless), so in **volume to dyn** any `v x orig > 1`
  (target above 0 dBFS) is clamped to 1.0 and the loudness falls back. Such frames belong to the
  volume parameter.
- volume range is 0..2 (+-6 dB), so in **dyn to volume** frames that raise a quiet passage by more
  than +6 dB (gain above x2) are clamped to 2.0.

In the volume-to-dyn branch, the inverse of `compute_dyn_gain(new_dyn, baseline) == v` above the
floor is exactly `v x baseline`. Below the floor the gain formula contains a "no content fade", so
an exact inverse would need a target beyond the range; the `v x baseline` approximation is kept
there and the converted frame ends up **quieter** (no content is silence, so the direction is
safe), matching the boundary stated by the `volume_to_dyn_is_effect_equivalent` test.

In the dyn-to-volume branch, frames the user drew take the frame's dynamic gain **directly** from
`compute_dyn_gain` (the single source of truth). Here it once recomputed `t / max(baseline, floor)`
itself, which diverges from the audio as soon as another factor (such as the "no content fade")
joins the gain formula and breaks the promise that gain is identical frame by frame before and
after conversion.

## `compute_mix_conversion_range`

Why skipping a frame means "do not write" rather than "write a neutral value": writing
`volume=1.0` is not "no change". `DynToVolume` would wash out the user's existing volume, and
`VolumeToDyn` would reset the user's volume to 1.0. "Conversion acts only on valid frames"
requires skipped frames to stay as they are; the caller removes `None` frames from the write
segments. Normally the baseline length equals the project frame count and the selection does not
cross the project end, so `skipped` is always 0; this branch only keeps abnormal data from being
written at a wrong offset.

## `convert_mix_param`

Why conversion must be done in the backend (a frontend-only move was disproved):

1. **Equivalence needs the baseline**: `dyn_target = volume x orig` and `volume = dyn_target/orig`
   both need the per-frame authority baseline (`TrackParamsState.dyn_orig`, full resolution),
   which the frontend cannot get (the edit exit of `get_param_frames` has already resolved the
   sentinel, and `orig` is sent only per window).
2. **Only the backend knows whether a curve exists**: which frames of the volume curve have data
   depends on the existence and length of `extra_curves`, which the frontend cannot judge (it would
   materialize no-data frames as explicit values).
3. **Atomicity**: the frontend used to call `set_param_frames` twice (write the target, then reset
   the source). Between the two `update_timeline` calls there is a snapshot window where "dyn has
   taken effect but volume has not reset", heard during playback as a sudden loudness jump. This
   command takes the lock once, makes one undo point, and commits one snapshot.

If the baseline is not ready, `dyn_orig` must be assembled for the current timeline (key hit)
before converting. A miss returns `{ok:false, reason:"analysis_pending"}` and triggers background
analysis; the frontend retries after `dyn_orig_updated`. Converting against the placeholder
baseline (1.0) would write the error into the curve permanently.

Selection segments arrive ascending: adjacent/overlapping ones merge (later wins, deterministic
with the frontend's multi-segment writes), disjoint ones stay independent, and **gap frames are not
written** (conversion acts only on the selection; the curve in the gaps is kept). Frames with a
missing baseline inside a segment are not written either (`None` splits the segment into
sub-segments, see `merge_write_segment_skipping_gaps`).

## `merge_write_segment`

Segments are applied to the curve in write order, so when a frame is covered by several segments
"later wins" and behavior is deterministic. The caller guarantees `start` arrives ascending
(selection segments are ascending). Selection segments are disjoint by nature, so the realistic
paths are only "concatenate adjacent" and "new segment"; overlapping input does not occur and
needs no handling here.
