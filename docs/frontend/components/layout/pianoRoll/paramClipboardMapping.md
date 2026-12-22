# paramClipboardMapping.ts

Source: `frontend/src/components/layout/pianoRoll/paramClipboardMapping.ts`

paramClipboardMapping.ts — the payload format of the param-line clipboard and the "clipboard → target selection" mapping.

## Why the clipboard carries offsets

When copying a multi-selection, what is copied is **several disjoint segments** (e.g. 0~1s, 2~3s). If, as in the old implementation, only a one-dimensional `values[]` were stored, the gap at 1~2s would be lost — pasting would squeeze the two segments end to end into 0~2s. So the payload is upgraded to `segments: [{startFrame, values}]`, where `startFrame` is the frame offset **relative to the copy start**, and the gap is preserved in full as a hole in the offsets.

## The one mapping rule (shared by preview / paste / post-cut mapping, see mapClipboardToTargetRanges)

Let the set of frame ranges of the target selection (multiple segments) be T, and O = the start frame of the first segment of T (the **start of the selection as a whole**, not each segment's own start); the clipboard's j-th segment occupies the offset range C_j. For each target frame f ∈ T, let off = f − O:

- if off falls inside some C_j → that frame is written with values[off − C_j.startFrame];
- otherwise (it falls into a hole of the clipboard, or beyond the clipboard range) → **not written**.

This rule satisfies both directions in the requirements:

- Copy 0~1s, 2~3s → target 0~3s: only 0~1s and 2~3s are written, 1~2s keeps its original value (not merged);
- Copy 0~3s → target 0~1s, 2~3s: the first segment takes the first 1s of the clipboard, and the second segment takes the last 1s of the clipboard (because that segment is offset 2s from the selection start); 1~2s has neither preview nor write.

For single segment ↔ single segment it degrades to the pre-rework behavior (aligned to the selection start + truncated beyond the selection length).

The frame rate is not resampled (same as before the rework): the frame number is the index of the write position, and `framePeriodMs` is used only for diagnostics and the duration conversion of the preview.
