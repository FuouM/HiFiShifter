# paramConversion.ts

Source: `frontend/src/components/layout/pianoRoll/paramConversion.ts`

Volume ↔ dynamics (dyn) curve conversion — UI-side direction planning and availability judgment.

## Why conversion is needed

When one has drawn an envelope with volume and later realizes it should be "dynamics" (or vice versa), the user need not redraw — one menu operation moves it over.

## Where the conversion is done (important: not on the frontend!)

Although the two share the same value range (0..4 ratio), they have **different semantic dimensions**:

- `volume` is a multiplicative gain: final gain = the value itself;
- `dyn` is a target level: final gain = value / original-sound baseline (`compute_dyn_gain`).

So the assumption "pure relocation = lossless" is **wrong** (the gain would become original value / baseline ≠ original value). Equivalent conversion needs per-frame baseline compensation (`dyn_target = volume × orig`, `volume = target/orig`), and the authoritative baseline and "which frames of the curve have data" are known only to the backend, so the round-trip conversion and the handling of sentinel frames and silence-guard frames are all done inside the **backend command** `convert_mix_param` (`commands/params.rs`), and the frontend does no arithmetic.

This module is responsible only for:

1. Direction planning (which parameter is being edited → command direction and switch target);
2. Menu item availability (a selection is required).
