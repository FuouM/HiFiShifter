# pitch_ledger.rs

Source: `backend/hifishifter-kernel/src/editor/pitch_ledger.rs`

The single representation, single assembly entry and single write entry of the original line
(`pitch_orig`).

## Why this module exists

The previous round stored "which original line is this" as one field (`pitch_state`), and no
producer was responsible for maintaining it: display composition rebuilt the arrays with
`..Default::default()` every round and reset it to "none", while the layout key was stamped as
"current layout" by two places that **took no part in assembly**. In the field this produced two
opposite reports at once: the frontend showed **no dashed line at all**, while the reference F0
used for rendering stayed on the old layout forever.

This round makes both **structurally impossible**:

1. **The tri-state is derived** (`original_pitch_state`). It is not a field, so there is no place
   to "forget to maintain" it. It has four inputs only: curve, content key, layout key, current
   layout.
2. **Curve and layout key are an inseparable pair** (`PitchBaseline`). `apply_assembled_pitch` is
   the **only** function that writes both, and `invalidate_layout` is the **only** one allowed to
   clear the layout key (and it keeps curve and content key, so the state is `Stale`, not
   `Absent`).

Division of labour with `param_authority::RootBaseline`: `RootBaseline` is the input of
**display composition** (curve + track settings + frame grid) and is filled from this module's
product; this module only answers "which original line is it, and does it belong to the current
layout". They share no fields, avoiding another "one field, two meanings".

## `PitchBaseline`

Why not two fields: with "curve" and "layout key" stored apart, "new key, old curve" is bound to
happen. The two stamping places seen in the field (`install_document_params` /
`refresh_analysis_baseline_for_root`) both came from this separability.

## `OriginalPitchState`

Why `Stale` is "drawable" rather than "none": the curve describes the previous layout (values at
old positions, 0 at new ones). Not drawing it at all would make the user believe analysis failed;
drawing it as usual (the frontend lowers opacity) is the fact. `Absent` is truly nothing: never
assembled successfully, and the render gate must wait.

Semantics of `since_ms`: after deriving the tri-state there is no stored "moment of entering
Stale"; what is given here is the **moment this read saw the mismatch**. It is for diagnostic
readouts only (the frontend takes just the state), so "a bit late" affects no decision.

## `baseline_of`

Why it exists: the read boundary receives a whole `TrackParamsState` (the display array after
authority composition), while the tri-state cares about only three things in it. A function makes
"which three fields are read" defined in one place. The previous round read a **fourth** thing (a
dedicated field), and composition reset it to its default.

## `apply_assembled_pitch`

Why it must be atomic: the three values describe one fact ("this curve belongs to this content
and this layout"). Writing them separately necessarily leaves an intermediate state that can be
read: new key with old curve never reassembles; new curve with old key reassembles forever.
Neither recovers.

## `invalidate_layout`

Why the content key is not cleared: the content key answers "does the curve describe this
content", and a layout change **does not change content** (`build_root_pitch_key` deliberately
does not include project position). Clearing it would describe a pure geometry change as "analysis
must rerun", and the render gate would wait a whole analysis round for it.

## `assemble`

Why it is a pure function: its inputs are only the timeline (geometry + track settings) and the
content cache. It never reads user edits and never reads the display array, which is exactly the
entry through which "user edits are frozen into original values". It returns `None` only when the
content cache is unavailable (the current implementation always returns `Some`).

## `PitchLedger`

What it solves: "does this root currently have an original line **belonging to the current
layout**" must be a decidable fact rather than a patchwork of fields. The owner of this type (on
the plugin side `DocumentSession`) therefore has only two operations: `assemble` and `insert`. The
latter is for "the editor session published the one it computed itself", because a document view's
`source_path` is an ARA persistent id and cannot read the content cache.
