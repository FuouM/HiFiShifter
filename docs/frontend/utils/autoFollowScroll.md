# autoFollowScroll.ts

Source: `frontend/src/utils/autoFollowScroll.ts`

Geometry and mode decision for auto-follow scrolling (playback follow) — pure functions, no DOM, no React.

## Main content

- Scrolling style: `computeAutoFollowScrollLeft` (pins the cursor at a fixed offset from the viewport's left edge);
- Paging style: `computePageScrollLeft` (flips a whole page only when crossing the boundary, stationary within a page);
- Unified entry: `resolveAutoScrollTarget` (mode dispatch + change threshold, shared by the two playhead bridge components);
- Mode values and normalisation: `AUTO_SCROLL_MODES` / `normalizeAutoScrollMode`.

## Purpose

Strips "whether to scroll this frame and to where" out of the rendering code: the two panels (timeline / parameter editor) only need to write the result into their own viewport carriers, without each implementing the follow semantics again.

## Relationship with other modules

- Upstream: the per-frame callbacks of `TimelineTransportBridge` / `PianoRollPlayheadBridge`;
- Downstream: `TimelineViewportAccess.setScrollLeft` / `PianoRollKernelHost.setScrollLeft`;
- Persistence: the mode is saved to disk through `SessionState.autoScrollMode` → `UiSettings.autoScrollMode`;
- Unrelated: drag edge auto-scroll (`components/layout/shared/edgeAutoScroll.ts`) — that is gesture-driven, and a separate line from this module's "playback follow".
