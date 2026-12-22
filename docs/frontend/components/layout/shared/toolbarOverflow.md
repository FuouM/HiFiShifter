# toolbarOverflow.ts

Source: `frontend/src/components/layout/shared/toolbarOverflow.ts`

The criterion for the toolbar's "insufficient width ⇒ tiered hiding" (pure logic, easy to unit-test).

## Shared by both editors

The parameter editor and the MIDI editor use the same gauge (`useToolbarOverflowTier` + `ToolbarSlot`). The yielding criterion has exactly one implementation; otherwise "what was measured" and "what is drawn" would eventually diverge, and the symptom is controls overlapping at some width. Each editor declares its own **tier table** (which slot yields at which tier); only the mechanism is shared. The parameter editor's table is at the `ToolbarSlot` use sites in `panel/ParamToolbar.tsx`; the MIDI editor's is in `midiEditor/midiToolbarSlots.ts`.

## Why it is needed

When the toolbar lacks horizontal space, if the browser is left to compress by itself, Chinese labels get squeezed into **character-by-character wrapping** (`参数编辑器` becomes two lines "参数编 / 辑器") — the ugliest kind of degradation. The correct approach is to **discretely hide** redundant items by priority until it fits.

## Why the criterion is symmetric

Hiding stops at "just fits", and restoring also stops at "just fits": at the same width, the compressing process and the restoring process get **the same** layout. If a "hysteresis margin" were used (entering by threshold A, exiting by A - H), restoring would lag behind compressing, and the user could observe the layouts of the two paths being inconsistent.

Now no "hysteresis margin" or frame-by-frame approximation is needed: the tier is computed directly from **one complete measurement** (see `toolbarGauge.chooseTier`). At the same width, compressing and restoring get the same result, because the criterion is the same pure function, not two rules in opposite directions.

## Tier convention

`0` = everything shown; the larger the number the more is hidden; for the exact correspondence see the `ToolbarSlot` use sites in `panel/ParamToolbar.tsx`.

## Iron rule: the tier can only decide "show or not", **not** "what exists"

The criterion is "given a width ⇒ pick a tier", so it requires that **the content itself be independent of the tier**: under the same parameters and the same switches, the DOM at tier 0 and tier 11 must be exactly the same, with only some slots `display: none`.

Once a control "is no longer rendered at some tier" (`return null` / conditional rendering), the criterion immediately turns into self-feedback:

    tier 2 measures "does not fit" → go up to tier 3 → tier 3 has one pill fewer → measure again, tier 2 "fits" now
    → back down to tier 2 → the pill returns → "does not fit" again → up to tier 3 → …

This is "controls flickering back and forth, flashing constantly": one round per frame, never converging. Therefore:

1. Everything that varies with the tier **must** be written as `<ToolbarSlot hideAt / showAt>` (always mounted, changing only `display`), tried tier by tier by `toolbarGauge` within the same measuring pass;
2. Reading `tier` at render time to decide "render or not" is **forbidden**;
3. The only place allowed to read `tier` is the layout **inside** the "⋯" menu — it does not occupy toolbar width.
