# fineAxisDrag.ts

Source: `frontend/src/utils/fineAxisDrag.ts`

The axis drag accumulator for the "fine adjust" modifier key.

## What it solves

When the fine-adjust modifier key is pressed / released in the middle of a drag, the displacement already accumulated **must not** be recomputed at the new ratio — that would make the value (gain, cents, depth…) jump back to some old position in an instant; the user sees a "flashback", and the drag in progress is interrupted.

The correct approach is **scale only the increment**: the whole gesture maintains one accumulated quantity, and each frame only adds "the small segment newly travelled in this frame" at the current ratio. When the ratio changes, all that changes is how much is travelled per frame **from then on**; the part already travelled is left untouched — so when switching the modifier the value is continuous and does not jump.

## The input may be coordinates or increments

The state compares only the difference between two adjacent `nextRaw` values, so `raw` can be an absolute pointer coordinate (the gain knob feeds `clientY` directly) or a "cumulative displacement relative to the press point" (kernel gestures feed the cumulative delta). The two feeding methods are equivalent.

## Why it is a separate file

It is the feel rule shared by the timeline (track / Clip gain, Clip pitch drag) and the vibrato preset preview canvas; defects like "does switching the modifier mid-way flash back" throw no error and can only be pinned by unit tests (see `fineAxisDrag.test.ts`).
