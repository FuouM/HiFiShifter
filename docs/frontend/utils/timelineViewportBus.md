# timelineViewportBus.ts

Source: `frontend/src/utils/timelineViewportBus.ts`

Timeline viewport event bus

The timeline's sticky layers (background grid / clip body canvas / waveform surface / grid overlay) do not move natively with the scroll container, and must commit their displacement (both horizontal and vertical axes) in the **same frame** as the native DOM content layer, otherwise layered drift of "Clip/waveform separated from the grid" appears during scrolling.

So all dispatching is **synchronous**: when committed inside the scroll event handler, all layers finish redrawing before the browser paints (scroll events fire before paint). Any rAF / state delay would cause a visible misalignment of more than one frame, and changing it back to asynchronous dispatch is strictly forbidden.

## Data flow

(Under the render kernel as the only path, both horizontal and vertical scrolling are maintained by the kernel's self-drawing, the native scroller has been deleted, and `syncScrollTop` no longer exists with it.)

```
horizontal scroll/zoom → useTimelineState.syncScrollLeft() / syncScrollLeftFrame()
  → scrollLeftRef/pxPerSecRef update immediately (the kernel truth is read back via liveReadersRef)
  → timelineViewportBus.emit(...)  (synchronous; the vertical axis carries the kernel viewport's scrollTopPx)
    → the frame committer synchronously calls all registered layers in a fixed layer order (see timelineFrameCommitter)
  → rAF/React state only drives non-visual updates such as clipping/windowing
```

## Migration note

New code should register layers with `register(layer, order)` and consume `TimelineAxis`, with all coordinates going through `timelineAxis.ts`. `subscribe()` / `getSnapshot()` are a compatibility layer kept for old subscribers not yet migrated; they sit at LAYER_ORDER.legacy and are drawn after all migrated layers.

## Cross-project contract (explicit)

The bus projection is **kept across projects**: the panel is not unmounted on project switch, and the DOM scroll position of the scroll container is authoritative, so after opening a new project the viewport continues (when the new project's content is shorter, the browser's clamped scrolling naturally triggers an emit correction). A late-mounted layer reading `getAxis()` agrees with the DOM; on a project session switch the panel calls `invalidate()` to force one redraw according to the current project content (see that method's description).
