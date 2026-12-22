# param_authority.rs

Source: `backend/hifishifter-kernel/src/editor/param_authority.rs` (re-exports) and `param_authority/{types,store,view}.rs`

Parameter-edit authority in project time. It stores only sparse runs of **explicit user edits**;
the display array is always a pure function of `(current analysis baseline + this authority)`.
Source-domain curves, anchor layers and diff capture do not belong to this layer: they would turn
"which geometry this stroke is pinned to" into a second source of truth.

Key boundaries:

- `values` holds non-default values only; pitch 0 / tension 0 / dyn -1 / volume 1.0 all mean
  "unedited".
- `placement` is in project seconds and allows a non-1:1 `seconds_per_frame`; stretching only
  changes placement and never resamples.
- Every write entry states intent explicitly as `(start_frame, values, present)` and never diffs
  the display array.
- `revision` increases monotonically; the frontend uses it to drop in-flight stale responses.

## `EPS`

Why not smaller: these seconds come from a host f64 / model f32 round trip, so a relative error
around 1e-7 is normal rather than an edit. A smaller tolerance would judge "no change" as a change.

## `POS_EPS`

Why a separate tolerance: `(sec - start) / spf` scales the seconds tolerance by the frame period.
At 5 ms, 1e-9 s is 2e-7 cells in position space. Using the seconds tolerance to decide whether a
cell is inside a window would randomly be off by one cell at the boundary.

## `window_covers`

Why "is there an edit" has exactly one criterion: a run stores **cells**; value i describes
`[start + i*spf, start + (i+1)*spf)`. Treating it as "valid only at the sample instant" leaves
the last cell uncovered: after a stretch the new duration is exactly one cell longer than
`(n-1)*spf`, and that frame falls back to the baseline (the user sees "edge frame reverts to the
original"). Treating the window as a **closed** interval would instead carry away the cell at the
window end (which belongs to the next material). The two mistakes are two sides of one problem,
so it is defined once here.

## `PlacedRun::value_at_project_sec`

Value i owns cell i and the last value holds through its own cell; it is not "valid only for its
own instant". Coverage is `window_covers`, shared with geometry splitting and target-range
clearing, so "which second has an edit" has a single answer across the whole chain.

## `PlacedRun::slice_by_project_sec`

Why `hi` steps back one cell: the window end is the start of the next cell, so a sample exactly
on `hi` belongs **outside** the window. Without that step, copying `[a, b)` would also take the
cell at `b`, and the paste would be one cell longer than the source, the extra cell being an
edit of the next material. The result keeps the original value bytes; boundary samples are not
resampled, so no error accumulates over repeated geometry operations.

## `ParamAuthority::restore_range`

Why the return value carries `changed`: callers decide from it whether to push an undo point and
re-render. The old implementation returned only the revision, so "nothing erased" and "erased
one" looked identical downstream, and a no-op still pushed an undo step (the user pressed and
nothing happened).

Why it is not limited by `project_sec`: runs live in **project time**, independent of clips. The
user can draw a line after the last clip (the write path always allowed it), so they must also be
able to erase it. The only upper bound is how many frames one request may erase.

## `ParamAuthority::has_runs_in`

Why it does not look at the display array: `pitch_edit` / `tension_edit` are derived caches;
"is there an edit" is answered by runs only. Using the display array would make "the baseline
happens to equal some value" count as an edit.

## `ParamAuthority::retain_roots`

Component state is a **per-instance** save: an instance serves only the tracks assigned to it, so
the payload it writes may carry only those roots. Without trimming, one instance would write
another instance's parameters into its own save, and restoring would pour them back onto the
wrong track.

## `ParamAuthority::absorb_display`

Why this is the correct replacement for the atlas `capture()`: the atlas treated the display
array as a **source-domain** curve and so had to solve again "which source does this display
span correspond to", which is exactly the step that cannot be solved under split / reverse /
loop. The authority itself lives in project time: the difference between the display array and
`compose_root_view` is exactly the frames the user changed, with positions one to one and no
mapping needed.

Only **editable** curves (`pitch_edit` / `tension_edit` / `extra:*`) are compared; analysis-derived
arrays are not user input and never take part.

How "changed back to default" is expressed: `write_range` with `present == false` means "this
frame returns to baseline" and also cuts any run already on that frame. So the criterion is just
`is_edited_value`: value equals default means do not write (and clear), otherwise write. Returns
the number of written spans (contiguous changed frame segments).

## `ParamAuthority::adopt_legacy_display`

Why it exists: saves of v4 and earlier stored the user's curves in `params.pitch_edit` /
`tension_edit` / `extra_curves`, and `authority` may be empty. v5 writes only the authority, so
when reading an old save that **only** copy of user data must be moved into the authority first;
otherwise "open old project, save once, the user's drawn line is gone". This is not compatibility
fussiness: no other copy of that curve exists to rebuild it from.

Three criteria:

1. Only **editable** curves are moved (analysis-derived arrays never take part).
2. A mismatched frame period means **do not move**: display-array indices are project positions
   only when "one frame = `frame_period_ms` ms" holds; a different rate means the payload came
   from another build, and guessing positions is worse than dropping.
3. `write_range` is the only write entry: it cuts "frames back at default" into run boundaries
   itself.

Why chunk by 1M frames: `write_range` accepts at most `MAX_RUN_VALUES` samples per call. Without
chunking, an old curve longer than 83 minutes could not be adopted at all, and the only
consequence is that the save drops it. It is better to become a series of runs than to silently
lose data.

## `ParamAuthority::place_runs_from_window`

Why the input is slices rather than a window: the paste source window may no longer exist (across
projects, source clip deleted). The clipboard carries the run slices as of the moment of copy, and
paste does a single linear remap, the same formula as `GeometryOp::Copy`, only with data from the
clipboard instead of the current authority.

Why the target window is cleared first: same semantics as copy; paste means "this span now belongs
to this data" and old content must give way. Otherwise two pastes would stack two mutually
overriding curves and "who wins" would depend on run `seq`.

## `ParamAuthority::runs_in_window`

Why it returns slices rather than whole runs: the part outside the window must not be copied away,
since one run can span the whole project. `slice_by_project_sec` already guarantees boundary
samples are not resampled, so "copy then paste" does not drift over repeated round trips.

Why sorted by `(start_sec, seq, id)`: the caller re-lands these pieces in the target window, and
overlap resolution depends on order. The source is already in this order, so keep it; reordering
would make "later writer wins" differ before and after the copy.

Why seconds rather than frames: the clipboard window comes from host geometry (project seconds);
frame numbers are another coordinate system. Converting once here spares callers from caring about
`frame_period`.

## `ParamAuthority::inherit_range`

Why it lives in the authority layer rather than the atlas: the split lineage used to be carried by
`ParameterAtlas`'s `copy_seeds` / `split_parents`, a second edit representation. The authority can
itself express "this curve now also exists in that window", by sampling once per frame and writing
back.

Why sample per frame rather than move runs: the source window may span several runs and may have
been overridden by `seq`; sampling is the only way to collapse those cases into one new run, and
the result matches what the user sees. Overlap follows the rule of `write_range` (the target range
is cut first).

## `RootBaseline`

What it is: `pitch_orig` / `dyn_orig` are arrays **indexed by project frame**, assembled
synchronously by the content cache for the current clip layout (see
`DocumentSession::baseline_for`). It is **not** an "analysis result snapshot": analysis results
are content-addressed caches, and the baseline is a pure function of "content cache x current
layout".

Why `layout_key` is mandatory: without it, "the clip moved" cannot be told from "the baseline is
still valid". The old implementation published only once when `!baseline_is_ready()`, so after a
move the baseline forever described the old layout: the old position kept the original curve while
the new position had `pitch_orig = 0` (the renderer judged "no source F0" and passed the original
audio through).

Why `pitch_target` was removed: its value came from `params.pitch_edit` (the display array,
including user edits), an entry through which "user edits become the baseline", and
`compose_clip_params` never sliced it. The display layer's "unedited frame" should equal
`pitch_orig` anyway.

### `RootBaseline::extra_params`

Track settings that do **not** belong to the frame grid (static vocoder parameters:
`breath_enabled` / `synth_mode` / `hifigan_tension` ...).

Why they live in the baseline: the input of `compose_root_view` is only "authority + baseline",
yet its output `TrackParamsState` must be a **complete** track-parameter view: curves are
overwritten frame by frame by the authority, settings are carried over unchanged from the
baseline. Previously the baseline carried only curves, and `display()` used `..Default::default()`
to leave `extra_params` an empty table, so every display composition wiped the switches the user
had turned on, and `gate_hifigan_effect_curves` then stripped the breath / tension / growl curves
("these three parameters have no effect at all").

Rule for new settings: any field that is "user setting, does not change with geometry, not part
of the frame grid" must join the carry list of `display()`, or it vanishes in the next composition
the same way.

### `RootBaseline::from_params` (layout key)

The layout key travels with the parameter table: the **assembler** writes it into
`TrackParamsState` (see `crate::editor::pitch_ledger::apply_assembled_pitch`), and it is carried
as is.

Why it was `None` before: the old comment said "the layout key is known only to the assembler and
`baseline_for` rebuilds it once on first use". That assumption does not hold under ARA: the
document timeline's `source_path` is the host's persistent id, the content cache builds keys from
real paths, and `baseline_for` can never rebuild anything. So "the first time" never arrives, the
baseline stays at "unknown layout" forever, and downstream treats it as "this is the current
layout".

### `RootBaseline::with_layout_for_tests`

Why production must not use it: "stamp the layout key as the current layout" is exactly the defect
that was removed. The curves were assembled for the old layout but the key says the new one, so the
assembler believes it is current and never reassembles. In production the layout key has exactly
one source: the one computed together during assembly.

### `RootBaseline::from_display`

Only for test fixtures and the legacy capture path. It fills `pitch_orig` from `pitch_edit`, which
is exactly the shape of "user edits frozen into original values" and must never appear on the
online path, whose baseline must come from the content cache (`baseline_for`).

### `RootBaseline::display`

Invariant: it must carry over "track settings that are not part of the frame grid".
`..Default::default()` means "every other field returns to default", which is valid only for
**derived caches**. Track settings are not derived caches; leaving them at default clears the
user's choice once in every display composition. The current carry list has just two items,
`extra_params` (static vocoder parameters) and `frame_period_ms` (the frame grid itself). Any new
track setting must join it and is watched by
`scripts/checks/check-effect-params-survive-compose.py`.

The layout key must also be carried out as is: it is the only answer to "which layout this curve
belongs to", and the three-state is derived from it (see `crate::editor::pitch_ledger`). Once it
was cleared together with the rest by `..Default::default()`, so the frontend always read
`Absent`; the user report "the ARA plugin cannot show the original pitch line at all" was that
line.

## `run_frame_window`

Why it exists: the semantics of `compose_root_view` is "ask `value_at_project_sec` once per frame
for each run", and that function returns `None` for frames outside the window. Asking over the
whole project frame count makes the cost `frames x runs`, a quadratic caused purely by how it was
written: it changes no value, it only turns "scroll the UI" into a composition of hundreds of
milliseconds.

Why it may be loose: the return is a **superset**; frames outside the range are still filtered by
the `covers` criterion of `value_at_project_sec`. Scanning a few extra frames does not affect
correctness, while scanning one too few leaves a gap in the edit line, hence one cell of slack on
each end.

## `compose_root_view`

Scanning only the frames each run covers: it used to be `0..count`, so composition cost was
"project frames x run count". With 240k frames (20 minutes @ 5 ms) and 64 edit runs a single
composition took 215 ms in a debug build, and it hangs on **every** parameter fetch (every GUI
zoom / scroll goes through it). After windowing, the cost returns to "project frames + sum of run
spans", decoupled from project length.

The display frame count is capped at 1M frames because run positions come from saves/host and can
be huge; the display array must be allocated by the real project frame count and never be sized by
an out-of-range run (one restore could otherwise allocate gigabytes). 1M frames matches the
kernel's existing parameter-frame budget.

Sizing by `span_end` rather than the last sample: a run stores cells and the last cell extends to
`span_end_sec`. Sizing by the last sample would make the view one cell short; after a stretch that
frame has no index to write to, and the user sees "edge frame reverts to the original".

## `compose_clip_params`

The window must match the writer: the clip content of the root array is written by `schedule.rs`
on the frames starting at `round(start)`. Slicing here with `floor` would put the baseline one
frame early overall (the "original line" differs from the audio by 5 ms, and only on the app path,
since the ARA path always has start 0).

An empty array means "this layer has no baseline", not a column of zeros. The clip-local arrays
are the renderer's only way to decide "are there original values": padding an empty `dyn_orig`
with 0 would resolve the DYN -1 sentinel to 0 dB and mute the whole clip, and a zero-padded
`pitch_orig` would pass "missing F0" off as a valid source curve. Non-empty but shorter curves are
still zero-padded to avoid out-of-bounds sampling.
