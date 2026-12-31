# timelineKernelHost.ts

Source: `frontend/src/components/layout/timeline/kernel/host/timelineKernelHost.ts`

Timeline render kernel · imperative host.

## Main content

Assembles the kernel modules into a runnable host: creates the WebGL2 context, the scroll kernel and the render loop; binds wheel / middle-button pan / scrollbar drag / keyboard input; inside rAF draws by layer order "grid → track row separators → clip block faces" (one draw call) and synchronizes the detail layer, playhead, ruler and track headers; rebuilds geometry when content / zoom / row height changes. The waveform layer is drawn through the `viewportLayers` slot (registered by `TimelineWaveformSurface`), and hit testing is done by `hitAt()` calling `kernel/interaction/*`.

## Purpose

This is the runtime carrier of "self-drawn scrolling + a single WebGL2":

- There is no DOM **content** layer that moves with native scrolling → no same-frame synchronized commit is needed, and rendering is scheduled entirely by rAF;
- Block-face geometry stays resident on the GPU in content coordinates → a scroll frame only updates `u_viewOrigin` (`repaint`, zero rebuild);
- Clip details (fade curves / snap triangles / pitch polylines) are carried by a Canvas2D overlay, likewise using the "content coordinates + window translation" strategy: scrolling within the window margin only moves the canvas, without redrawing.
- Clip headers (knobs / badges / names) have a canvas of their own above the detail and viewport layers. It is redrawn every frame in viewport coordinates, because a header sticks to the left edge while its clip scrolls: translating a pre-drawn canvas cannot show that. Hit testing uses the same geometry (`resolveClipHeaderViewportGeometry`).

## Relation to other modules

- Upstream: the React shell (`TimelineKernelView`) provides the DOM nodes and the data mirror. The playhead position is additionally connected directly to the panel's visually interpolated ref through the `args.playheadSec` getter (the mirror lags one commit behind, see `readPlayheadSec`).
- Reuses: `runtime/timelineAxis` (coordinate projection), `runtime/buildTimelineTicks` (ticks), `runtime/timelineCanvasModel` (clip geometry), `runtime/timelineCanvasStyle` (style / fonts), `runtime/timelineCanvasRenderer` (detail layer drawing), `runtime/timelineScrollRange` (zoom resolution).
- Independence: pure TS (no React); GL resources, event listeners and the detail canvas are all released in `dispose`.

## Two dirty-marking channels (do not mix)

- `invalidateScene()`: content / zoom / theme changes → rebuild **all** GPU geometry on the next frame;
- `invalidatePlayhead()`: per-frame playhead movement (60fps) → **repaint only**, geometry untouched. If the playhead misused the former, it would re-upload the vertex buffer every frame, defeating the purpose of the kernel.

## Coordinate system conventions (review checklist)

- Block-face instances and detail-layer drawing **both use content coordinates**; the former is translated by the `u_viewOrigin` uniform, the latter by the canvas element's `left/top`. They share the same window origin and do not separate while scrolling.
- The ruler playhead lives inside the ruler content layer (uses content-coordinate `left`); the track-area playhead lives inside the kernel viewport container (uses viewport-coordinate `translateX`). Mixing them causes double-counting of scroll or sticking to the screen.

## Boundary: the ruler and track headers stay DOM

The ruler (including the Tempo Map row) and the left track headers are heavily interactive, low-frequency DOM subtrees and are **intentionally** not moved into the canvas (moving them would mean rewriting Tempo flag dragging, inline editing, the context menu and the level meters). This host only synchronizes, inside rAF, the part of them that follows the viewport (see `syncDom`). Only the track area (grid / clip waveforms / interaction hit testing) is drawn by the kernel.
