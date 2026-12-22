# TimelinePanel.tsx

Source: `frontend/src/components/layout/TimelinePanel.tsx`

TimelinePanel — Timeline panel UI component (slimmed down).

All business logic has been split into 4 hooks:

- useTimelineState → state / ref / viewport / scroll / coordinate conversion
- useTimelineDragDrop → Tauri native drag-drop + custom drag from the file browser panel
- useTimelineClipActions → Clip multi-selection + operation callbacks
- useTimelineEventHandlers → global event listeners

This file only keeps: JSX rendering + glue + the bridge to the drag hooks.

## Playhead bridge

`TimelineTransportBridge` writes the ruler playhead every frame (a React declarative element), and calls `kernelHostRef.invalidatePlayhead()` to ask the kernel to redraw the **track-area** playhead — the latter is written only inside the host's `draw()`, and the kernel render loop is driven purely by dirty flags; a mirror change does not mark dirty automatically (without the request it would never redraw).

## Render path

The track area is **always** hosted by `TimelineKernelView` (the WebGL2 render kernel). The old implementation (native scrolling + Canvas2D `TimelineScrollArea` / `TimelineSurface` / `TrackLane` / `ClipItem` etc.) was deleted with the "single path" change; there is **no runtime either/or and no second path to fall back to** here.

## Failure handling

When WebGL2 is unavailable the kernel view reports failure (`handleKernelUnavailable`), and this panel renders `KernelUnavailableNotice` instead — a self-service troubleshooting screen (cause + checklist + copyable diagnostics). Measured: WebGL2 works in pure-CPU environments (including without a GPU) (ANGLE + SwiftShader); only configurations that explicitly forbid software rasterization fail.

## Historical background (do not delete)

The kernel used to be opt-in with a default following `import.meta.env.DEV`, which made packaged builds **silently fall back to the old renderer** (Phase 3 plan R8). The conclusion is "never silently degrade": failure must be reported explicitly.

See also: `docs/superpowers/specs/2026-09-13-timeline-single-path-design.md`
