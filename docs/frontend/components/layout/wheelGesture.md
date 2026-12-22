# wheelGesture.ts

Source: `frontend/src/components/layout/wheelGesture.ts`

wheelGesture.ts — wheel / touchpad gesture → action semantics resolution.

## Main contents

- Distinguishes the axis characteristics of a mouse wheel and a touchpad (`getWheelGestureAxis`, `isLikelyTouchpadWheelGesture`).
- Maps raw deltaX/deltaY + modifier keys (zoom/scroll/pan request) to concrete actions: `getParamEditorWheelAction` (parameter editor), `getTimelineWheelAction` (Timeline), `getVibratoDragWheelTarget` (vibrato drag amplitude/frequency).

## Relation to other modules

- Called by PianoRollPanel.tsx, usePianoRollInteractions.ts and the kernel host `timeline/kernel/host/timelineKernelHost.ts`, which dispatch the resolved action to the concrete scroll/zoom implementation. The old caller `TimelineScrollArea.tsx` was deleted with the old render path (in kernel mode the wheel gestures are resolved by the kernel host itself).

## Maintenance notes

- "horizontal/vertical scroll request" and "free-scroll" (two-axis free scrolling) must be clearly distinguished; the first free-scroll branch may only use `&&` (both pressed at the same time), not `||` (either pressed), otherwise it swallows the standalone horizontal/vertical shortcuts and causes "shortcuts sometimes don't work". See the comments at the head of each function.
