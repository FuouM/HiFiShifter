# axisGain.ts

Source: `frontend/src/utils/axisGain.ts`

The per-axis accumulator for the "device-feel multiplier".

## Same family as `fineAxisDrag.ts`, but managing another multiplier

That one manages the "fine-adjust modifier key" (boolean, pressed by the user); this one manages the **multiplier that comes from the device**: pressure strength, the touch lead-in fine ramp, and touchpad low-speed compensation. All three require the same invariant —

**Scale only the segment newly travelled in this frame; never recompute the total already accumulated.**

Otherwise, as soon as the multiplier changes, the value instantly jumps back to some old position ("flashback"), interrupting the drag in progress. `fineAxisDrag.ts:1-18` already argued this rule completely; this module merely generalises it to continuous multipliers.

## Why `fineAxisDrag` is not changed to accept a continuous multiplier

It is shared by 8 files and 14 call sites, and its behaviour is pinned by `fineAxisDrag.test.ts` and `VibratoDialog.test.tsx` (including the specific feel "the frame the modifier key is just pressed walks 0.65"). Changing the signature would ripple to all call sites and shake the existing assertions. Composition leaves it completely untouched: the device multiplier passes through this module first, and the result is fed to it — two stages in series, each satisfying "multiply only the increment", so the whole also satisfies it.

## Why no transition frame is needed

The transition frame (0.65) of `fineAxisDrag` is to avoid the stuck feeling that "the pointer suddenly cannot pull" when the multiplier drops suddenly. The multiplier here either changes continuously (pressure) or only ever gets **faster** (the touch ramp 0.35 → 1.0) — getting faster never makes one think "it cannot be dragged", so no transition is needed.

## Design constraint

Pure functions + pure data, no contact with DOM / React, fully unit-testable in the node environment.
