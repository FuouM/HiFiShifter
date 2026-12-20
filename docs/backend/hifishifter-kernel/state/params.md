# params.rs

Source: `backend/hifishifter-kernel/src/state/params.rs`

The `TimelineState` parameter-curve command layer: reading and writing linked param curves, range
clearing, stretch resampling, extract/apply between a clip and its root track, and migration of
legacy parameter curves. Parameter curves are the kernel's hottest edit path (see
`docs/param-blocks.md` for the three-layer model and its invariants). The methods were moved
mechanically out of the giant `impl` block in `model.rs` with zero behavior change; types live in
`super::model`.

## `read_path_key_invalidation_enabled`

Why the switch exists: after the invalidation point moved from the read path to the write path,
the only failure mode is "some writer forgot to invalidate", which shows up as "my edit has no
effect". With `HFS_PITCH_KEY_INVALIDATE_ON_READ=1` the symptom either disappears (a writer was
missed) or it does not (another cause).

## `TimelineState::invalidate_pitch_caches_for_projection_change`

Why it must live on the **writers**: invalidating on the read path (the GUI fetches params every
frame) turns "read once" into "maybe recompute once", so any projection mismatch becomes several
whole-track reassemblies per second. A writer knows what it changed; the read path does not. The
criterion belongs on the side that knows the facts.

The criterion is still the **same keys** (`build_root_pitch_key` / `build_root_pitch_layout_key`):
the writer does not describe what it changed; it only asks "is the key I compute now still the one
I remembered?". That never misses (any field that enters the key mismatches) and never overfires
(an unchanged key changes nothing; keys contain only assembly fields, nothing from the display
layer).

Why the early exit looks only at the content key: an empty content key means the root never
assembled successfully, so there is nothing to invalidate and the next `build_pitch_job` assembles
as usual. The early exit also saves two full hashes; the function runs on every assembly publish,
and the expensive part is the rounds that hash for nothing.

Why it does **not** look at the layout key: an empty layout key may just mean "already invalidated
in the previous round, not yet reassembled", but the **content** may still have changed in this
round (new material / new analysis algorithm). In that case the content key must be cleared,
otherwise a curve describing different material would be taken as this content's original line.

Why the count records one state transition only: "layout key cleared" is a **state**, not an event.
After one layout change every assembly round asks "is the key still the same?" again, and the answer
"no" does not mean another change happened. The early exit (layout key already empty => skip) is
the implementation of this count; if the count followed the key, the reading would become once per
round. For the layout-only branch the count criterion is "is the layout key still set", which
answers "is this a state transition", not "did this round find a mismatch" (the latter holds every
round).

Why the log includes the projection fingerprint: "which root's key changed" cannot answer "why".
The clip count and the first 8 bytes of the hash separate "the clip set changed (52 vs 50)" from
"the geometry of the same clip changed": the former is a projection inconsistency, the latter a real
edit.

## `TimelineState::extract_linked_params_from_root_range`

Extraction uses the **locate** window: the clip's own frames, identical frame by frame to what the
assembly side writes. The cover window would carry one neighbour frame and cause 1 frame of bleed
after pasting.

Padded slices are mandatory (never `get(start..end)`): `extra_curves` do not span the project
length. `set_param_frames` grows them only to the last written frame and `ensure_params_for_root`
does not pad them. When a clip range extends past the end of a curve array (the clip holds the last
valid point of the parameter and everything after is default), `get()` returns `None`, the extracted
curve is empty, and a move/copy clears the old range while writing nothing to the new one; user
data is destroyed (it looks "initialized"). pitch/tension always keep the project length and are
unaffected. Missing frames are padded with the reference value (0 for pitch/tension, the parameter
default for extra curves).

T11, why the **edits** are moved and not the display array: unedited frames of the display array
equal `pitch_orig`, so moving the whole slice carries the **old** original values to the new
position (the user sees "after the move the original line is still the old one"). The edit curves
are extracted first and rendered into the payload with "unedited = default", so the receiving side
can fill those frames with the **target position's own** original values.

## `TimelineState::clear_linked_params_in_root_range`

Clearing uses the **cover** window: better to clear one frame too many than to leave residue of the
clip's last frame (the user sees "after moving, a short stub of the curve at the old position
cannot be deleted"). The cover end and the locate end differ by one frame; see
`frame_grid::clip_frame_cover`.

## `TimelineState::ensure_params_for_root`

The read path must have no side effects (I7). This function used to also detect a changed key,
clear it and emit `[INVALIDATE]`. Its only caller is parameter fetching (the GUI, 6 times per
second x 3 parameters), so "reading a parameter" became "maybe recomputing once": any projection
mismatch was amplified by reads into several whole-track reassemblies per second. The field log
showed 389 `[INVALIDATE]` lines in 86 s, each followed by 50 `[pitch:trim]` lines.

Invalidation now belongs to the writers (`invalidate_pitch_caches_for_projection_change`, called
from assembly / geometry / source-content paths that **know the facts**), and the only criterion for
"assemble or not" is `pitch_analysis::analysis::build_pitch_job`, which already compares keys and
lengths. The read path is therefore reduced to "ensure the entry exists plus a grow-only resize".

Escape hatch: `HFS_PITCH_KEY_INVALIDATE_ON_READ=1` restores the old read-path comparison. It is only
for diagnosing "a writer was missed, so edits have no effect": with it on, behavior is identical to
before the change (at the cost of the self-excitation coming back).

Cache invalidation is not user-data loss: this code used to clear `pitch_orig` and `pitch_edit`
together. A changed key only says that **our original line may be stale**, not that the user's line
is invalid; keys change because of a material re-publish, a sample-rate change or even a session
rebuild. After clearing, the user saw their curve vanish and then replaced by a **different**
re-analysed curve: a visible flicker plus a data loss. Now only the key is set to None (the next
assembly recomputes) and the curves stay as they are; the drawing side decides opacity from whether
`pitch_orig_key` is empty, and the re-analysis replaces them with **more complete** values. The
discipline: a root's `pitch_edit` may only be replaced by "more complete" values, never by empty
ones.

### `resize_curve`

Grow only, **never truncate**. The array length is **storage** and the project length is
**geometry**. Letting geometry crop data means "drag the last clip one step left and the whole
track's param curve shrinks one step", yet that curve is something the user drew, not a cache that
shrinks with the window.

How it hit "editing a clip resets it": `target` comes from `project_duration_sec()`, and moving the
last clip left or trimming it makes that smaller, so `pitch_edit` / `tension_edit` / all
`extra_curves` were truncated together, and moving back could not restore them (only `fill` is
padded).

What about the render window: cropping is the **reader's** job; synthesis looks only at the span it
needs. Storage stays monotonic, so that "changing it back" can restore the original.

### `resize_exact`, and why two resize flavours

`*_orig` is a **cache** (analysis output) whose length must equal this round's window: analysis
scheduling and gating judge "is it up to date" by `pitch_orig.len() == target`, so truncating and
zero padding are the correct semantics. `*_edit` is **user data** and may only grow (see
`resize_curve`).

The read path must not change values: the legacy migration of "`pitch_edit` = full copy of
`pitch_orig`" moved to the load boundary (`TimelineState::migrate_legacy_dense_pitch_edit`). Only
growing arrays is allowed here, never normalizing by value; a VocalShifter import happens to write
both as the same curve, and the first `get_param_frames` once cleared the whole `pitch_edit`
because of it.

## `TimelineState::migrate_legacy_dense_pitch_edit`

Why at the load boundary and not on the read path: the read path runs on every `get_param_frames`,
and per-frame value normalization would zero the VocalShifter import's target line
(`pitch_edit == pitch_orig`) on the spot (seen in the field on 2026-12-16). The migration runs once
at project load.

The criterion is the shape of the whole curve, not `project_file_version`: v7 spans two semantics,
dense and sparse. Only the shape "same length as orig, every frame with orig>0 is equal, all other
frames 0" is an old copy; a sparse target line (zero holes in the middle) is never hit, even if one
target value happens to equal orig.

## `TimelineState::migrate_legacy_breath_separation`

Why this step is needed: before the parameter alignment, tension was a **render post-process**
unrelated to HNSEP (`ensure_hifigan_tension_cache` was called independent of `breath_enabled`), so
the old version applied the tension curve even with the switch off. Tension is now an Rd glottal
model (reshapes only the harmonic branch) and must go through separation; with the switch off the
curve is stripped and takes no part in synthesis (see `pitch_editing::gate_separation_curves`).
Without migration, projects that "drew tension but never switched it on" would **silently lose the
tension effect**, and the user would think the project was broken.

Criterion: a curve counts as "really edited by the user" only if it **deviates from its default**:

- `hifigan_tension` defaults to `0.0`
- `hifigan_growl` defaults to `0.0`
- `breath_gain` defaults to `1.0`

"Does the curve exist" is deliberately not the criterion: an empty curve and an all-default curve
are equivalent, and testing existence would let a merely materialized, unedited curve flip the
switch and cause a needless HNSEP separation. When the switch is already on nothing happens (the
user's choice stays). Non-finite values (NaN/Inf) do not count as a deviation, consistent with
`TENSION_ACTIVE_EPSILON`. The deviation threshold is `TENSION_ACTIVE_EPSILON` (1e-3), the same as
the other "is the curve effective" checks, **not** `f32::EPSILON` (1.19e-7): the latter would flag
tiny, invisible values that the whole codebase treats as "unedited", enabling the switch for no
reason, triggering an expensive HNSEP render and changing the audio.

It must run only once (gated by `project_file_version`): the migration "turns the switch on for an
old project"; it does **not** "guarantee the switch is on". After opening an old project the user
can **turn the switch off by hand**, which is legal and designed (the curve is kept but takes no
part in synthesis). If the migration re-ran on every open, that manual choice would silently flip
back on at the next open, tension would reappear and the audio would change. Hence it only runs for
`project_file_version < 6` (the version that introduced the switch semantics); once a project is
saved as v6 the switch state is entirely up to the user. Do **not** switch to "does the switch key
exist": in old projects where the user turned the switch off the key also exists with 0.0, which is
exactly the case this migration has to cover.

Write step: it must use `entry().or_default()` and not `get_mut()`. A project with only clip-level
curves and no track-level param record has **no** entry for that root in `params_by_root_track`;
`get_mut` returns `None` and would **silently skip** the write, yet that is one of the very
scenarios this migration covers (a clip's own curves bypass the track-level setting).
