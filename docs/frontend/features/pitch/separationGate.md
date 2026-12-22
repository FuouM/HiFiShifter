# separationGate.ts

Source: `frontend/src/features/pitch/separationGate.ts`

The dependency gate of the "breath separation" switch over other parameters.

## Main contents

- `SEPARATION_GATED_PARAMS`: the list of gated parameter ids.
- `isGatedBySeparation()`: whether a parameter is currently unavailable because the switch is off.
- `findBlockedEditParam()`: whether `editParam` sits on a gated parameter (needs to fall back).

## Purpose

`breath_enabled` (UI name "气声分离", breath separation) is the **common prerequisite of breath volume and tension**:

- `breath_gain` (breath volume): the noise branch exists only in the HNSEP separation path;
- `hifigan_tension` (tension): Rd tension reshapes only the **harmonic** branch, so it also depends on separation.
- `hifigan_growl` (growl): GRWC growl modulates only the **harmonic** branch, so it also depends on separation.

When the switch is off, these parameters are greyed out in the UI and cannot be selected, and their curves are **not editable**; curves already displayed do not disappear because the switch is turned off (see `paramNeedingVisibilityOnGate`), but **the gate itself is not responsible for lighting up any curve** — whether a curve is drawn is always decided by the user's "eye" switch, regardless of whether horizontal space is enough. Meanwhile the backend strips these two curves from the data it sends down, so they **do not take part in synthesis** and **do not trigger HNSEP** (see `gate_separation_curves` in `backend/src-tauri/src/pitch_editing.rs`).

`formant_shift_cents` (formant) is **not** gated: it goes through the `keyShift` of the mel stage, unrelated to HNSEP, and works as usual with separation off.

## Relation to other modules

- Consumer: `PianoRollPanel` (pill greyed out, `editParam` fallback, parameter dropdown greyed out).
- Backend counterpart: `pitch_editing::gate_separation_curves` (synthesis-side stripping) and `hifigan_tension_active_for_clip` (decision-side check). Both sides' criteria share one origin and boil down to "is the switch on", so this file does not re-implement threshold semantics.

## Maintenance notes

When adding a parameter that "depends on separation", only add it to `SEPARATION_GATED_PARAMS`; the backend curve-stripping list `HIFIGAN_SEPARATION_GATED_CURVES` must be updated in sync (the two lists must be identical, otherwise "greyed in the UI but actually in effect" or the reverse appears).
