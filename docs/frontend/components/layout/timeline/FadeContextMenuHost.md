# FadeContextMenuHost.tsx

Source: `frontend/src/components/layout/timeline/FadeContextMenuHost.tsx`

The host of the fade context menu.

It is mounted inside TimelinePanel. It listens for the global open event, renders FadeContextMenu, and commits shape/curvature changes to Redux (optimistically) and to the backend.

## Stale snapshot problem (important)

The open-event payload carries only the identity `{clipId, isOut}`. It **must not** carry a static snapshot of shape/dir. Otherwise every curvature slider commit would update Redux, but the menu would still render the object frozen at the moment of opening, and the controlled `value` would bounce back forever = "the slider cannot be adjusted". So on every render, shape / curvature / effective length are resolved live from Redux by that identity.

## Multi-selection (issue 4)

When the right-clicked clip belongs to a multi-selection, shape / curvature / reset apply to **all selected clips** (the same rule as batch edits such as gain/mute: `getBulkEditableClipIds`).

## Undo management (issue 3)

The backend is the undo authority. A menu session uses a **lazy undo group**: `beginUndoGroup` (which pushes the "before session" snapshot) is called only on the first commit, and all writes during the session use `checkpoint:false`. When the menu closes (by any path), the throttled trailing value is flushed and `endUndoGroup` is called. The whole session = a single undo step, and no empty undo step is produced when the menu is only opened without modifying anything.

Double-click reset of curvature may happen outside the menu (double-clicking the envelope line directly). With no active session, it opens/closes an undo group by itself, so the reset is also undoable in a single step.
