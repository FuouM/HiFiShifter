# gestureSession.ts

Source: `frontend/src/features/session/gestureSession.ts`

Gesture session: turns "the user is holding a finger down" into state in Redux that a reducer can see.

## Why it must be in the store

Arbitration of out-of-order replies happens in the reducer (`applyTimelineState`), while "is a Clip being dragged right now" used to exist only in the ref of a React component. So the reducer could only guess through `_interactionLockCount`, and that counter is 0 in the parameter editor, during touch panning, and in the "pressed but not yet displaced" window — a late old snapshot could still overwrite the edit in progress, which the user sees as "dragging, then it snapped back".

This module is **pure logic** (does not import the store / React), so three rules can be pinned by unit tests:

1. When depth goes 0 → 1, record the baseline revision;
2. Snapshots that arrive during the session are **not applied**; only the newest is kept (compared by revision);
3. When depth goes 1 → 0, hand that one back, and the caller decides whether to apply it.

## Why "defer" and not "filter conflicting entities"

Ripple edits on the timeline have no locality: dragging the right edge shifts all following Clips. A per-entity diff is neither computable nor explainable, while "defer the whole snapshot until the gesture ends" is the only approach that is both simple and correct — and when the gesture ends the backend will certainly send another committed snapshot, which usually already supersedes the deferred one.
