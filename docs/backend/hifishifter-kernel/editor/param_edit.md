# param_edit.rs

Source: `backend/hifishifter-kernel/src/editor/param_edit.rs`

Sparse authoritative representation of parameter edits: only the frames the user explicitly
changed are recorded.

The analysis-derived `pitch_orig` / `dyn_orig` / `tension_orig` share one `TrackParamsState` with
the user edits, but their lifecycles are opposite: the former must be re-analyzed on every
geometry change, while the latter must keep source-domain identity across move, stretch, trim and
split. Storing both as whole-curve arrays lets any geometry refresh overwrite the new analysis
result with an old analysis snapshot, and the user sees the parameter line return to its original
value.

This module reduces explicit user edits to sparse contiguous runs: a frame that does not appear
never has an edit, and display composes them with the current analysis baseline. The standalone
app and the ARA plugin share the same extraction, remapping and composition primitives.

## Why runs need anchors

The two meanings of "lock the parameter line" differ in one thing: the edit **follows the
material** or is **pinned to the project position**. The old model stored that at authority level
(one `Placement`), so a stroke drawn after a move had no position of its own to pin to; it could
only inherit the whole authority's frozen window, which described the **previous** geometry. The
anchor pushes this down to the run: each run remembers which stretch of project time it was drawn
on. Locked = no anchor (follows the material), unlocked = anchor (pinned). The switch is therefore
a pure metadata operation: only the `anchor` field of runs changes, and source frames and values
do not move at all.

## `EditAnchor`

Why an anchor is pure data: it describes one mapping (project window <-> source window) that can
be recomputed one to one at any time, so "pinned / unpinned" is reversible: toggling only changes
the `EditRun::anchor` index and not a byte of the curve. The old model stored "where it is pinned"
as an authority-level `frozen: Vec<RegionGeometry>`, which could only describe the geometry **at
the moment the authority was created**; later strokes had nowhere to pin and were interpreted as
"follows the material". That is the cause of "move, then draw a stroke, and the line lands in the
wrong place".

## `EditRun::anchor`

Why an index rather than an inline struct: one stroke on a clip usually covers dozens of runs
(pitch / tension / dyn each have a curve), all sharing the same window. Inlining would repeat the
same window data dozens of times, while the `u32` makes "where this stroke is pinned" a pointer
that can be re-pointed as a whole. The lock switch is thus an O(run count) index reset, not a data
move.

## `EditCurve::end_frame`

Why not `runs.last()`: runs are sorted by `(first_frame, anchor)` and layers may overlap, so the
end of the last run is not necessarily the end of the whole curve. `max` answers "how far does
this curve reach".

## `EditCurve::runs_in_layer`

Why by layer rather than "take all": the same source frame can hold both an "old pinned stroke"
and a "new stroke following the material". Composition must map the two layers separately; if one
layer is interpreted with the other's project position, the user sees "toggle the switch and the
line jumps elsewhere".

## `EditCurve::value_at`

Why a reverse linear scan: `partition_point` requires runs to be monotonic in `end_frame`, which
fails when layers overlap (runs of one layer are separated by other layers), and it would skip
the run that actually covers the frame. The first run found in reverse is "the segment written
last", consistent with "latest intent wins".

## `EditCurve::value_at_in_layer`

A layer usually has just a few runs (one stroke = one run), so a linear scan is both correct and
cheap. Interleaving across layers removes the premise of any binary search based on "globally
ordered".

## `EditCurve::normalize_layer`

Why it must be able to trim: `set_lock_mode` pins the whole "unanchored layer" onto an anchor; if
that anchor already has strokes, the two layers fall into one layer. Without trimming, `validate`
would regard the curve as illegal, while it should mean "the stroke the user drew last wins".

## `EditCurve::remove_frames_everywhere`

Why all layers: when the user redraws on the same material, the intent is to overwrite those
frames, not to stack another copy. Clearing only the "current layer" would let the same frames in
an old anchor layer keep projecting to another project position, which is exactly the shape of
"after a move the line is still at the old place".

## `compose_curve_in_layer`

The unanchored (locked) and anchored (unlocked) layers are two independent edits: the unanchored
layer follows the current geometry, the anchored layer is pinned to its own project window. Mixing
them in one sampling would let one layer be interpreted by the other's mapping, which is exactly
"toggle the switch and the line jumps elsewhere".

## `extract_edit_curves`

Why it trusts only the user-modified flag: when unedited, `pitch_edit` is the **analysis target
curve** (equal to `pitch_orig`, or a user-imported MIDI target); that it differs from the original
value does not mean the user changed it. Diffing against it would write the whole "analysis
result" back as an edit. The flag is set by every real write.

## `is_edited_value`

For `pitch_edit`, 0 is the "back to the original line" sentinel and **any value > 0 is an explicit
target**, even when it happens to equal the analyzed original line (a VocalShifter import target
can). It must not be judged by `value ~ orig`: that is a leftover from the dense-format era and
would judge a legitimate `target == orig` as unedited. The `orig` parameter is kept for the
existing shape of other parameters / callers; the pitch branch no longer reads it.
