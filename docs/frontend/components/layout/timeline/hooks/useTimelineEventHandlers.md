# useTimelineEventHandlers.ts

Source: `frontend/src/components/layout/timeline/hooks/useTimelineEventHandlers.ts`

Global custom event listeners.

Split out of TimelinePanel.tsx. Responsible for:

- `hifi:timelineEditOp` (the single entry point for timeline edit operations: copy/cut/paste/pasteTracks/split/delete/normalize/group/ungroup/cycleTake/selectAll/deselect. It is dispatched in a directed way by the global route `focusRouting.resolveEditOpRoute` according to the active edit surface. The event name is the contract; consumers no longer judge focus themselves)
- `hifi:nudgePlayhead` (nudge the playhead)
- `hifi:selectAdjacentTrack` (switch the current track up/down; changing track only changes the track focus and does not bring `applySelectedClip` to restore the clip selection remembered by the backend, see the explanation inside that listener)
- `hifi:zoomTimelineFocus` (focus zoom)
- context menu dismiss (close on outside pointerdown)
- `hifi:focusCursor` (scroll to the center of the playhead; the focusing after a paste is driven by `pendingPlayheadRevealSec` + the `TimelinePanel` `useLayoutEffect`)

## The viewport source must be mode-agnostic

Zoom and focus in this module both need to "read the current viewport + write the horizontal scroll". In render-kernel mode the old scroll container is not mounted (`scrollRef.current === null`), so everything goes through `TimelineViewportAccess`: reads use `getScrollLeft/getViewportWidth`, writes use `setScrollLeft` (common to both modes). Only "zoom landing" has to distinguish modes (the old mode had to commit React state first to re-lay out the content width; kernel mode can commit atomically in one go).
