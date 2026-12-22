# host_edit.rs

Source: `backend/hifishifter-plugin/src/host/reaper/host_edit.rs`

Pure planning and real host writes for the original GUI geometry commands. It never edits the
actor's private timeline to fake REAPER success: a command is done only when the host wrote and the
geometry read back.

## `HOST_GROUP_ID_MAX`

A single shared constant: the write side (this file) and the producer (`host_group_id_for` in
`editor/webview.rs`) must fall in the same range. With a literal in each place, changing only one
would make a group legal on the producer side and rejected whole on the write side.

## `ClipEdit::take_direction`

The active take is the bound take: `patch.reversed` goes through the existing geometry / mirror /
completion-gate path (`host_take_direction` + the D_STARTOFFS mirror write) and the receipt checks it
by clip-level fields. Only **sibling takes** need to be located by GUID on the spot, which is not
"one more field" but another kind of target addressing.

## `ClipReceipt`

The receipt must answer two different questions:

1. does the host echo finally agree with `after` (diagnostics, `divergences`);
2. which fields did this patch really write (decides which fields may overlay the payload by `after`,
   `overlay`).

They cannot share one list: `fields` always contains structural fields such as `start_sec` /
`clip_gain` (even when the patch moved none of them), and overlaying with them would change the host
truth that was never written.

### `gain_layers` field

Gain has two layers (item / take), and "`gain` in the payload" is a third projection. When a
divergence appears, "payload X expected Y" cannot say which of the three layers is wrong: the two
mirror-image lines seen on site looked like a write failure but were a projection writing the item
gain into the take layer.

## `HostEditPlan::receipt`

Why shape / curvature must enter the gate: they were not in the gate, so a "curvature only" patch had
`matches()` always true; the response came back at once with the **pre-edit** dir/shape, the frontend
applied the authoritative echo as a whole and the curve **snapped back** until the UI timer
refreshed the geometry, a visible jitter. The length was always in the gate, so only shape /
curvature drags jittered.

Why the expected values depend on the axis version: on continuous axes (>= 7.81) a shape preset
writes the preset's own `(curvature, S)` and the HFS `dir` carried by the same patch is ignored (see
the write block); on the old axes `C_FADE*SHAPE` and `D_FADE*DIR` themselves are written.

Why `fade_*_s` enters the gate now: it once stayed out because "the GUI payload has no such field (S
exists only in the `host_fades` reading)", and using it as a criterion would make the gate never
match. That reason is gone since the payload gained a **top-level** `fade_*_s`
(`decorate_host_fades_locked`). Leaving it out has the same consequence as the old dir/shape jitter:
an S-only patch always matches, the echo returns with the old S and the curve snaps back.

Why both gain layers enter the gate and both use `after`: the item gain (`D_VOL`) and the take gain
are two independent knobs written through two paths (`write-item:` and `write-take:`). The gate once
held only the patch's `gain` (take layer), so an item-gain write had **no readback criterion at
all**: an item-gain-only patch always matched, the frontend applied the authoritative echo whole and
the knob snapped back to the old value until the next geometry refresh. `after` is used rather than
the patch value because `after` is the applied authoritative snapshot (including the `clamp_gain`
result) while the patch value is only a request; judging by the request would count "the host clamped
16 to 15.8" as success.

Why direction and looping enter the gate: reverse / loop are patches that change **only that bit**:
position, length and source window over the whole media do not move, so without these two entries
`matches()` is always true. The response then returns at once with the **pre-edit** `reversed=false`,
the frontend applies the authoritative echo whole, and the user sees the waveform go "reverse ->
forward -> reverse" (a real-host reverse log; corrected only 2 s later by the geometry refresh). It is
the same defect class as the dir/shape snap-back: every field a patch changes and the payload carries
must enter the completion gate.

Why S enters the gate (second spot): it was once only compared by curvature because "the GUI payload
has no such field"; now the payload carries top-level `fade_*_s`, and skipping it would make an S-only
patch always match with the echo carrying the old S, so the curve snaps back.

Per-take write-back enters the gate as well: every field a patch changes and the payload carries
needs the real echo; sibling takes' direction / channel mode live in `takes[]` and are collected
separately (see the take matching in `matches`).

## `HostEditReceipt::divergences`

It is not a success criterion any more. The receipt's only use used to be "was the write successful",
yet it compares the **payload**, the product of another asynchronous path (editor timeline -> atlas
projection -> serialization). Judging a synchronous write by the progress of an asynchronous path
produces two kinds of error: a slow echo => a false failure report; a wrong field (for example the
`clip_gain` that was never projected, fixed in that round) => failure **forever**. Now the criterion
serves **diagnostics** only: non-empty means "the host says something different from what we wrote",
worth a note, while the write itself was already confirmed by the return code of `execute_managed`
and the structure read-back (the host's direct answer).

It must share the write pre-check's tolerance: the pre-check uses `host_value_compatible` (relative
tolerance `1e-6 + 1e-9 * max`, see `host::geometry`), while this once used a **purely absolute** `1e-6`.
The asymmetry creates a window: the write is accepted (the difference lies within the relative
tolerance) but the completion gate judges "the host has not caught up". `playback_rate` hits it
easily: it is f32 in the kernel and is compared with REAPER's f64 on write-back, a round trip with
about 1e-7 relative error; `start_sec` / `length_sec` of long projects also sit at the edge of the
absolute threshold.

Compare only the bits this patch really wrote: `fields` always contains structural fields such as
`start_sec` / `clip_gain`, while `after` is "the snapshot before the patch + this patch". Comparing
**unwritten** fields against `after` pits a pre-patch value against a post-patch payload, always off
by one step. The two mirror-image lines of the reproduced +12 dB -> reset arose exactly so: the knob
wrote `item_gain`, `gain` (take layer) did not move, the expectation stayed at the pre-patch value
while the payload held the post-write value.

## `HostEditReceipt::gain_layers`

Needed because gain has two independent layers (the item `D_VOL` and the take `D_VOL`) and the payload
adds a **projection**. When a divergence appears, a message like "clip X gain=4 expected 1" cannot say
which layer is wrong: the host did not write it, the kernel state lagged, or the projection wrote the
wrong layer. That on-site round (+12 dB -> reset, two mirror-image lines) took a whole round to find
out that the **projection** was at fault. It is produced only when a gain-type divergence exists: a
line per clip would flood the log and carries no information without a divergence. Each layer carries
its name: `item=` is the timeline knob and `take=` the take property panel; the old line had only the
bare keys `clip_gain` / `gain`, exactly where the mirror readings left "which layer is wrong" open.

## `HostEditReceipt::overlay`

I-E2: the authority of a successful write is **the value we wrote**, not the echo of the host model.
The payload is the data the frontend **applies as a whole** after receiving it: as long as it stays at
the old value the user sees "snaps back after the edit", even if the write succeeded and we return
`ok`. Only "the bits that were written" are overlaid because `fields` always carries structural
fields such as `start_sec` / `clip_gain` (also when the patch moved none of them), and unconditional
overlay would change the host truth that was never written. Overlaying only the bits the patch touched
is equivalent to "apply `after` on top of the payload"; everything else keeps trusting the host.

## `HostEditReceipt::matches`

Compiled for tests only, so that "the receipt still recognizes a stale echo" stays pinned without
leaving a dead method in the library that could be misused as a success criterion. Production code
has no caller.

## `gain_layer_label`

The two mirror-image on-site lines (`gain=4.0 expected 1.0` and `gain=1.0 expected 4.0`) took a whole
round to trace to "the wrong layer was written". With the layer in the name, a glance tells whether
item or take disagrees, although the two fields in the payload differ by one prefix only.

## `validate_fade_axes`

A pure function because "which fields land on which axis set" is domain knowledge that should not be
buried in a 200-line loop (hard to read and to test). The official header
(`sdk/reaper_plugin_functions.h`) marks the two axis sets as complementary ranges:

- `C_FADE*SHAPE` / `D_FADE*DIR`: v7.80 and earlier
- `D_FADE*DIR_NEW` / `D_FADE*DIR2_NEW`: v7.81 and later

Therefore: an unreadable version (`None`) is rejected, no guessing; an old-axis host + S parameter is
rejected (S exists only on the new axes, and what cannot be done is not dropped silently); a new-axis
host + shape preset is **accepted**. It was rejected once because "the preset -> (curvature, S)
mapping was not calibrated yet"; that mapping is now measured (`hifishifter_kernel::fade_axes`), so
preset buttons work on new-axis hosts. A shape number outside the table (out of range or a fractional
variant) is still rejected: the host silently turns it into another shape (measured: writing `5.1`
reads back `SHAPE=7`).

## `patch`

- Two gain layers: `itemGain` writes the host item's `D_VOL`, `takeGain` the take's `D_VOL`. The bare
  `gain` is kept only for old frontends (the backend reads it as the take layer, see the alias note
  on `ClipStatePatch::take_gain`).
- Plugin-owned properties the host cannot express: the host has no concept of clip color /
  formant warp, so they are **not written to the host** but land in the local authority
  `EditState::clip_local` (the same technique as `fades`). They were once outside the allow-list, so
  any `set_clip_state` carrying either was rejected whole and the user saw "audio block edit
  rejected".
- The three gain keys share the kernel's bounds: the item is non-negative and the take keeps its
  sign. The write path still rejects a negative take separately (the host has no "negative D_VOL"),
  but the model layer must accept legal negatives first, or "readable but not storable" loses the
  polarity during normalize.
- `hostGroupId` does not use the generic cap: the generic cap serves geometry quantities (seconds /
  rates / gains), while the group id range is `0..=HOST_GROUP_ID_MAX` (2e9; the hash modulo of
  `host_group_id_for` covers the whole range). Letting it use the geometry cap would reject about
  99.95% of group ids at parse time, and the dedicated check below (same range, and integer-only)
  would be unreachable. Each is responsible for its own range.
- Reverse is writable now. The old code rejected it whole because "this module writes only
  numeric/string fields and cannot build a `SOURCE SECTION`". That reason was right, only the
  conclusion expired: direction is now a **structural** write-back by
  `source_direction::rewrite_take_direction` (see `execute_managed`). Whether it can really be
  written is decided in the pre-check by `HostClipTarget::can_reverse_clips()`; the frontend has a
  capability bit from the same source to decide whether the menu item appears.

## `EditorSession::plan_host_edit`

The lock is taken with `checked` because the function **writes the editor timeline back to the
host**. If the lock was poisoned by a panic in some thread earlier, `lock_or_recover` hands back
clip state that may be half written; using it to change the DAW would upgrade a local panic to
project-level corruption (S1). So the write is refused on recovery and the user takes the explicit
"refresh / reopen" recovery path instead of silently corrupting data. The timeline is no longer `mut`
because parameter lines are not moved here any more (see below), it is only read. The host-thread
probe / gate: see `host::thread_mark`. By default it only logs a reading; with `HFS_HOST_LOCK=refuse`
it refuses, making "host thread waits on a long lock" visible on the spot.

### Move commands: parameter lines belong to the atlas projection

The `TimelineState::move_clips` step was removed. It moved the parameter arrays in
`EditorSession.timeline`, but that timeline is rebuilt whole from a snapshot every frame and
`params_by_root_track` is replaced whole by the atlas projection (`EditState::apply`): after moving,
the next frame overwrote it. The line therefore had no user-visible effect and made "locked parameter
lines" look flaky.

Now curve position has **one** decider: the project-time run of `ParamAuthority` picks the anchor by
the **current** settings (see `anchor_is_locked`). It is called by the geometry write-back side (ARA
`end_editing` and the native extension geometry refresh), and this function is exactly the signal
source for "geometry is about to change".

`before` is still cloned first because the pre-check below compares the "pre-edit" position with the
host's current geometry. Reading late would compare the new value with the old and misjudge a normal
edit as "the host changed during our edit".

### Per-take write-back planning

The frontend rewrites `set_clip_take_reversed` / `set_clip_take_channel_mode` into
`hostTakeReversed` / `hostTakeChannelMode` of `set_clip_state` (`{takeId, ...}` objects). The kernel
`ClipStatePatch` does not know them (serde drops unknown fields), so they are taken from the raw
request. The active take is folded into the clip-level patch: the bound take is the active take, and
after folding into `patch.reversed` / `patch.channel_mode` the existing paths (geometry conversion,
mirror SOFFS, receipt gate) apply unchanged. Only sibling takes go to the side fields, located by GUID
by the write loop.

### Loop windows are not intervals

`source_start_sec / source_end_sec` are **wrap-phase anchors** on looped sources (the frontend
`slipWindow` wraps both ends by modulo, and end < start is legal after wrapping; the kernel engine
consumes them by `rem_euclid` of the anchor). The interval formula `(end - start) / rate` necessarily
gives a negative number for them. It was rejected outright before, the symptom being "a slip submit of
a loop clip reports `source trim window must have positive length`". The length can only come from the
patch itself (a trim carries `lengthSec`) or from the pre-edit value (a slip keeps the length), and
both sources already land in `after`.

## `host_start_offset`

The host `D_STARTOFFS` value: a reversed take stores the **mirrored** start (`D - forward end`);
forward takes (and reverse + looped source, which takes the kernel wrap branch) store the forward
start itself. `project_host_take_facts_locked` restores host mirror coordinates into a forward window
for the kernel (see `hifishifter_kernel::take_geometry`) and this is its **inverse**: when writing it
must flip back into the mirror domain, or a reversed take is shifted as a whole by
`media length - forward end`. When the total media length is unavailable it returns `None`: better not
to write than to write a wrong start.

Why reverse does **not** distinguish loop from non-loop: the read side gives a "forward window" for
both, and under reverse the **end** of the window is the anchor (for loop it is the right end of
"anchor -> usable bound", for non-loop the right end of "end - consumed"). The mirror relation
`soffs = axis - forward end` is one formula for both. The old implementation gave loop its own branch
and wrote `source_start_sec` back directly, while the read side's window end was clamped to
`min_bound`, so a loop + reverse take drifted `soffs` on every write.

## `host_forward_window_start`

The write pre-check once compared `target.geometry.source_start_sec` (the host **mirror** domain)
directly with `edit.before.source_start_sec` (the editor timeline, **forward** domain on reversed
clips). On a reversed clip these are values of two different coordinate systems: the check either
always failed (the user saw "host source window changed before GUI commit" and one edit was
rejected) or passed by luck. After converting both to the forward domain the criterion holds in both
directions.

## `host_take_direction`

There is only one encoding (measured on a real host). REAPER 7.85's `Item properties: Toggle take
reverse` (41051) writes:

```text
SOFFS = D - forward window end
<SOURCE SECTION LENGTH <forward span> MODE 3 STARTPOS 0 OVERLAP 0.01> ... </SOURCE SECTION>
```

where `MODE 3` = "whole media + reverse" (bit semantics in `super::source_direction`). So **reverse**,
loop or not, uses this one set of parameters:

- `LENGTH` = the forward window span (for loop the window is `[0, anchor]`, span = anchor);
- `SOFFS` = `D - forward window end` (host mirror domain).

On `MODE 3` the read side (`take_geometry`) gets a section that is "the whole media", axis = D, anchor
= D - SOFFS = forward end, bit for bit the inverse of this.

**Forward**: remove the SECTION and set `SOFFS = forward window start` (absolute coordinates), which
is exactly what the host writes when it toggles back by itself.

When the total media length is unavailable, or the forward window falls outside the media, it returns
`Err`: better not to write than to write a structure that cannot be read back.

For loop the wrap domain is the whole media and the anchor is `min(source_end, D) mod D`, the same
formula as the read side `(min_bound.min(anchor), anchor)` (the window start is 0 there).

## `write_sibling_take_direction`

`DirectionEdit` is computed here because the sibling take's forward window and media length exist
only on the host thread (SECTION reading / PCM source length) and are unavailable at planning time.
The forward window is solved from host readings (SOFFS / LENGTH / PLAYRATE / SECTION) through
`take_geometry` and then folded into the encoding for the target direction, with the same mirror
formula as `host_take_direction` (`soffs = D - forward end`).

The host action path: `run_item_action` first switches I_CURTAKE to the target take and switches back
afterwards (the pitch envelope creation uses this existing rule). The direction is computed by the
host's own toggle, whose structure is byte-identical to our encoding (compared on a real host, see
`source_direction`).

### `sibling_take_direction_edit`

An unreadable direction bit means forward and is not an error: `PCM_Source_GetSectionInfo` returns
false for a bare source without a SECTION wrapper, the normal shape of "never reversed", the same
rule as `reversed_now` (unreadable counts as forward). Only a missing media duration while **writing
reverse** is an error. Going back to forward: SOFFS = the forward window start and the SECTION is
removed (`rewrite_take_direction` is idempotent for a source that is not a SECTION).

## `set_take_channel_mode_for_take`

`I_CHANMODE` is a take property: `GetSetMediaItemTakeInfo_Value` works for **any** take pointer on the
item, and the pointer is claimed by GUID on the spot via `HostClipTarget::take_pointer_by_guid`.
The old value serves the rollback when the whole batch fails. The write is followed by a read and a
compare: a host refusal or a converted value is reported honestly, so "clicked but nothing happened"
does not pass as success.

## `execute_managed`

### Pre-check

Same criterion as binding (`host::geometry::host_value_compatible`). The code once used a 1e-6
absolute threshold here while binding used 1e-7: `before` is a **derivative** (f32 round trip through
`normalize_takes`), and normal rounding between that and the raw host value would be judged "host
changed", the user seeing "host clip changed before GUI commit" and one edit rejected.

The numbers are put into the message because this sentence is the **only** on-site evidence the user
and the developer get: the status bar shows only "audio block edit rejected" and the log has only this
line. Without the numbers "one track header off", "one mirror domain off" and "really one drag off"
cannot be told apart from outside. The original prefix is kept because the frontend classifies it as
retryable by substring (see `clipEditFailure`).

Both sides are unified to the **forward** domain before comparing: host geometry is the mirror /
section-relative domain, while `before` comes from the editor timeline (restored to forward on
reverse). The media total length is the ARA source duration that `before` carries: it is the
authoritative "pre-edit" reading and is frozen with the clip.

No window => reject: when the direction cannot be read, or the clip is reversed with no mirror axis,
there is no comparable value for the "host start". Letting it pass would compare values of two
different coordinate systems, the source of both symptoms "every edit on a reversed clip is judged as
host changed" and "passes by luck".

### Fade shape / curvature / S

The host field depends on the host version. The official header marks the two axis sets as
complementary ranges (`sdk/reaper_plugin_functions.h`): `C_FADE*SHAPE` / `D_FADE*DIR` for v7.80 and
earlier, `D_FADE*DIR_NEW` / `D_FADE*DIR2_NEW` for v7.81 and later. So the code **must** branch by
`fade_axes_v2`, not by mode or by guessing. The HFS own style is stored only when delegating (the host
hands the boundary envelope to HFS to render); otherwise the host's own axes are written directly.
The code once required delegation **unconditionally**, yet REAPER never delegates, so the whole shape
editing path was dead.

When delegating, axis semantics are not validated: the shape is rendered by **HFS itself** (`FadeStyle`
goes into the plugin state) and host axes are not involved; stopping it by the host version would block a
path that works. But the S parameter has no place in `FadeStyle`, so it is still rejected instead of
silently dropped. When writing host axes directly the axis validation is needed (unknown version /
new axes do not accept presets).

Plugin-owned per-clip properties the host cannot express are only registered, not written to the
host. The key is `edit.native_id` (`ara-item-{guid}`), consistent with how `clip.id` is derived in
`EditState::apply`, so it still matches after a cold rebuild (`fades` uses a bare GUID because it goes
through the geometry lookup; the two key conventions differ and must not be mixed).

### Direction (reverse) structure write-back: pre-check

Only pure computation here, because the real chunk read/write sits at the **end** of the write loop:
it must read the text after position / length / rate were written, or it would overwrite the numbers
just written.

The mirror axis is the **smaller** of the two readings: the read side `take_axis_sec` takes min of "end
of the section" and "ARA source duration"; if the write used the larger, the anchor read back would be
off by `D - ara` (milliseconds at container-header level => slight content misalignment). The same rule
on both sides makes them exact inverses.

### Per-take write-back: pre-check

Only the capability bit is checked and no pointer is resolved: the sibling take's pointer and geometry
are resolved in the write loop (only the freshest host reading right before writing can be trusted).
Here "can this host do it at all" is settled so that a doomed batch is rejected whole before the first
setter is touched.

### Write loop

- `applied` is registered **before** writing: when a write fails midway, the last clip may be half
  written (position changed, length not yet) and it must be rolled back as well.
- `applied_structural`: rolled back the same way (the chunk back to the original text / toggle the
  action once more).
- `applied_take_modes`: restored to the old values (take pointer, old I_CHANMODE); kept apart from
  `applied` because they write another take.
- Rate writes preserve pitch explicitly; plain move/trim never changes the user's B_PPITCH.
- The sign is kept: a negative rate is **one way** REAPER expresses reverse (the other is the
  `SECTION` `MODE` reverse bit). It once always wrote a positive value, so a single rate edit silently
  turned reverse into forward. The sign comes from the host's raw reading and is not inferred from the
  clip.
- Reverse must write the **mirrored** start: host `D_STARTOFFS` on a reversed take is
  `D - forward end` (F-4 measured) while the clip holds the **forward** window after mirror
  restoration. A clip whose direction changes in this run is not written here: SOFFS and SECTION are two
  components of one computation (offset inside the section vs. absolute coordinates), writing them apart
  would overwrite each other, so the structural write-back below writes them once.
- Fades must be written **in the same pass** as geometry: the moment `D_POSITION` lands REAPER writes
  `D_FADEINLEN_AUTO` / `D_FADEOUTLEN_AUTO` by the project-level auto-crossfade, and the plugin
  overwrites it right away with the **model value**, so that "crossfaded" intermediate state is never
  read by anybody: without an intermediate state there is no "the envelope flashes crossfaded then
  changes back". This is not "write again to overwrite" but part of one edit: `(start, length, autoIn,
  autoOut)` are a set of geometry facts that live and die together.
- Item gain writes the host item's D_VOL (the layer the user turns on the timeline knob), and `after`
  is written instead of the raw patch: `after` is the authoritative value after kernel normalization
  and the receipt is generated from it; writing the request would make "what the host received" and
  "what the receipt claims" diverge.
- Take gain writes the host take's D_VOL (the take property panel layer). They must be written
  separately: in REAPER they are two fields and two knobs. Once there was a single `gain` that wrote to
  the item, so the take side could never be written; the other way round (early on) a value was written
  into the take and the knob the user turned on the timeline ended up on the take.
- The model value is recorded so that read-backs trust it (see `NativeHost::model_auto_fades`). This
  record is the **storage** of "the plugin is the only authority of fades": the two host fields are
  only a landing spot shared by us and REAPER, not the criterion.
- Two cases for fades: when delegating, the host keeps the default style and HFS shape/dir go to the
  plugin state; **when not delegating the host's own axes are written directly**, the path that lets
  users adjust fade type and curvature.
- A shape preset is written as **a pair** of components: >= 7.81 has no writable "shape number", the
  shape is determined by `(curvature, S)`; each of the seven presets maps to a fixed coordinate pair
  (measured table in `hifishifter_kernel::fade_axes`), so writing a shape writes both components. Within
  one patch the shape overrides dir: when the UI switches presets it sends `fadeInShape` **together
  with** the default `fadeInDir` of that shape (HFS's own curvature axis,
  `DEFAULT_FADE_DIR_BY_SHAPE`), but the two axis sets are not one parameterization: measured, the old
  `D_FADEINDIR` and the new `D_FADEINDIR_NEW` both read back remapped values. If HFS's dir overrode the
  preset's curvature, a user who clicked "slightly convex" would get linear (preset 1 = `c 0.5` while
  HFS's default dir for that shape is 0). The curvature slider sends patches with **dir but no shape**
  and is unaffected.
- An S in the patch wins: the code once wrote the preset's S and `continue`d, **silently dropping** the
  `fade_*_s` of the same patch. When the patch gives S explicitly that is the more specific request
  of the user/caller, so it is written; only without it the preset's own S is used. The receipt
  compares by the same rule.
- The structural write-back is done **last**: it reads the text after position / length / rate were
  written. The sibling take direction write-back follows the same "last" rule (the chunk read sees the
  text in which this batch's numbers are in effect); rollback uses the same `applied_structural` chain.
  The sibling channel mode is a field setter + write/read/compare, and the old value goes into
  `applied_take_modes` to be restored when the whole batch fails.

### Commit and rollback

Local properties share the geometry commit point: when the host write fails they roll back together
(`locals` is dropped). The revision is **not** bumped here, geometry already bumped it; a batch with
only local properties writes nothing to the host but still has to re-project, so it is merged in the
same transaction and `prepare()` runs below.

Why rollback is mandatory: the write loop commits clip by clip, so when clip N fails the first N-1 are
already on the host. Without rollback the user sees "some clips moved + one rejection", and that
"rejected" is read as "nothing happened"; the difference is the most glaring part of user reports
(the edit took effect yet an error was reported). Rollback makes "rejected" and "unchanged" the same
thing again.

Structure first, then numbers: the structural write-back writes the **whole chunk**, so writing it
back to the original text also undoes that clip's numeric edits; numeric rollback then applies only to
clips not covered by the structure write-back, or the original text just restored would be rewritten
again in the mirror domain.

Undo on the take it was applied to: the bound take uses the original entry; a sibling's direction
action must be toggled back using the pointer of the same take (undoing on the active take means
flipping a take the user never touched).

Sibling take channel modes are written back with the old values. They write another take and are not
affected by the chunk rollback above (a chunk rollback restores the whole original text and so has
already undone them, hence it is applied only to items **without** chunk write-back). A chunk
write-back covers the **whole** item and has already undone the numbers; the action path only changed
direction, so position / length / SOFFS still have to be rolled back field by field.

### Completion gate

A successful write-back does not mean the completion gate can close. Numeric / structural write-backs
land only on the **host**, while the gate compares the **editor timeline**, whose take-level facts
(reversed / loop / channel_mode) have only one update path: native manifest `ui_tracks` republish ->
`ui_geometry_revision` advance -> `refresh_ui_geometry` projection. That path is held down by three
throttles:

- the manifest early-exits when "token unchanged + less than 1 s since the last sample" (the direction
  bit does **not** advance the host's `GetProjectStateChangeCount`, so an unchanged token is normal);
- the timer's 100 ms enumeration throttle (silently skipped when busy);
- `try_transaction` gives up the round when a background transaction holds the document.

The real-host consequence of the three combined (23 on-site failures): the gate used up its budget (24
backoffs = about 10.6 s) while REAPER's ARA document resync arrived only at +11.2 s. The user saw
"clip was edited in the host but its ARA geometry has not caught up", the optimistic update was rolled
back and the geometry refresh "re-confirmed" it later. The clipboard write-back path
(`execute_paste` / `execute_delete`) already pulled the new geometry back synchronously with
`refresh_host_transport()`; a geometry write-back needs it most (it is itself a geometry edit), and
omitting it was a gap.

Why `ui_inventory_sampled_at` is cleared and not only a refresh called: the manifest refresh inside
`refresh_host_transport` is early-exited by "just sampled", and the write-back just changed the host,
so that "just sampled" snapshot is exactly the pre-write one. Clearing the sample time makes the next
enumeration run for sure; a direction-bit change goes `facts_changed` -> publish at once ->
`ui_geometry_revision` advance -> the gate matches at the next `get_timeline_state`.

`note_host_write_completed` is the one single entry: a successful write lands only on the **host**
while the gate compares the **editor timeline**. The manifest sample time, the geometry cache and the
presentation generation must be invalidated together; missing any one makes `HostEditReceipt` read
the pre-write geometry and report a successful write-back as "the host did not catch up" (the user
sees "fade / auto-crossfade had no effect").

## `DirectionWrite`

The two paths roll back differently: a chunk write-back writes the original text of a **whole item**
(undoing the numbers written in this batch too), while a host action only changed the direction and
the numbers must still be rolled back field by field per geometry. Mixing them would rewrite the
fields already restored in the mirror domain once more. For `Action`, `take` records which take the
action acted on (bound or sibling); rollback must undo the same one, since undoing on the wrong take
flips a take the user never touched.

## `write_take_direction`

Two paths:

1. **Whole item chunk rewrite** (`super::source_direction::rewrite_take_direction`): keeps everything
   except the target take's `SOURCE` / `SOFFS` byte for byte; the only way to "change just this one
   take" on a multi-take item;
2. **The host's own `Item properties: Toggle take reverse`**: the host does **not** allow an extension
   to rebuild an item carrying an online ARA FX (real-host evidence in `super::take_env`), and under take
   FX placement that item is exactly the one hosting this plugin. The structure it writes is
   byte-identical to path 1, so the model sees one state.

Selection order: first check whether the item is the one this instance hosts itself (placement cache,
no host call): if so go **directly** to the action and skip the few-hundred-KB read/write that is
doomed to be rejected. Otherwise try the chunk first (take-exact), and if it is rejected (the same
project may hold other ARA instances) fall back to the action.

Verification after writing is mandatory: the value of `SECTION MODE` belongs to the host and the
repository has no second source of evidence that could replace this measurement. A mismatch returns an
error; the caller rolls the whole batch back and "clicked but nothing happened" is never disguised as
success.

SOFFS is pinned by the model: the host toggle mirrors `D_STARTOFFS` by itself, but against **its**
own old value (this batch has not written this clip yet). Pinning it to the value `DirectionEdit`
computed keeps the round trip independent of the host's state at that moment (measured on a real host:
this setter is still writable on reversed sections).

## `restore_applied_geometry`

The scope is deliberately limited to geometry (position / length / source start): batch moves change
only those, and rolling them back is what makes "rejected = unchanged" hold. Volume and fades are
**not** rolled back: their "original values" are spread over two host fields (`patch.item_gain`
writes the item's `D_VOL`, `patch.gain` the take's `D_VOL`) while this function only holds the kernel
Clip's `before` and cannot read the original host readings of those two layers; writing back from the
wrong source is worse than not writing. Such failures are still reported honestly and the Undo block
is kept.
