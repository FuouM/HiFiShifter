# TimelineTransportBridge.tsx

Source: `frontend/src/components/layout/timeline/TimelineTransportBridge.tsx`

The timeline playhead bridge: writes the visual playhead every frame, follows scrolling according to the current auto-scroll mode, and requests the kernel to repaint.

## Main content

Lands the per-frame result of the shared visual clock (`useVisualPlayhead`) in three places: the `visualPlayheadRef` read by the capture-band right edge, the timeline viewport (auto-scroll), and the track-area playhead (via kernel repaint).

## Purpose

The high-frequency path during playback must bypass React: this component only returns null, so the 60Hz `onFrame` does not re-render the timeline panel.

## Relation to other modules

- The geometry and mode decision of auto-scroll are in `utils/autoFollowScroll` (`resolveAutoScrollTarget`); this component is only responsible for writing the result into `TimelineViewportAccess` and broadcasting the value that actually took effect.
- The viewport truth is in `ScrollKernel` (kernel mode) or the native scroller (mount-time fallback), see `viewport`.
- Isomorphic to the one in the parameter editor: `PianoRollPlayheadBridge`. The two share the same entry function, so the "scrolling / paging" semantics cannot drift between the two panels.
