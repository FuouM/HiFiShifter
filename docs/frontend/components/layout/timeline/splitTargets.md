# splitTargets.ts

Source: `frontend/src/components/layout/timeline/splitTargets.ts`

The operand resolution for "split at the playhead", the only copy in the whole app.

## Why it must be a separate module

This decision has three consumers, in three different execution phases:

- `useTimelineClipActions` (callback phase, actually dispatches to the backend);
- `useTimelineEventHandlers` (event phase, keyboard op);
- `TimelinePanel` (render phase, the `disabled` of the menu item).

Each of the three previously wrote its own interval comparison, and with **inconsistent precision**: the menu used the closed interval `>= start && <= end`, while the execution side used the open interval `> start + 1e-6 && < end - 1e-6`. So when the playhead sat exactly on a Clip edge, the menu item was lit but clicking it did nothing (`eligibleIds` was empty and the backend was never called). Once consolidated into a pure function, the decision has a single copy, can be locked directly in unit tests, and will no longer drift.
