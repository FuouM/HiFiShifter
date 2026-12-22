# vibratoDragAdjust.ts

Source: `frontend/src/components/layout/pianoRoll/vibratoDragAdjust.ts`

Parameter-adjustment mapping and step computation during vibrato dragging.

## The line tool is also under this file's jurisdiction

The line tool is "vibrato tool + line preset" (see `STRAIGHT_VIBRATO_PRESET_ID`), so it follows the same drag and adjustment logic, with only the starting preset fixed. This file does not open a second set of rules for it.

## What this file is responsible for

Maps the inputs "wheel / arrow keys / side button / preset switch" into depth, rate and preset changes on the drag working copy (`VibratoDragWorking`). Pure functions, touching neither React nor the canvas — so the feel rules can be unit-tested.

## Semantics of the working copy

A drag always maintains a **working copy** on top of the active preset:

- At the start, depth and rate are taken from the active preset;
- During the drag, the wheel / arrow keys change the copy, **not the preset itself**, and it is not kept across gestures;
- When the preset is switched, the copy is replaced wholesale by the new preset — the user is changing the "timbre", and stacking the previous preset's adjustments onto the new preset would give something that is neither A nor B.

A preset itself can be changed only in the preset editor. A drag quietly rewriting presets is the most annoying mistake of tools like this: the next time the user uses the same preset, its timbre is already different from last time, and there is no way to notice.
