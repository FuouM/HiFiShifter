# clipInstances.ts

Source: `frontend/src/components/layout/timeline/kernel/scene/clipInstances.ts`

Timeline render kernel · clip instance building.

## Main content

Converts the array of clip models already projected to **content coordinates** into a GL instance buffer (25 floats per clip, layout in `runtime/timelineClipGlRenderer`): computes the visual style per clip, decides the separator seam between neighbors, and writes the instance data. The buffer is reused across frames (doubled on demand) to avoid per-frame allocation.

## Purpose

The clip block faces of the single WebGL2 renderer are drawn by "a batch of instances + one draw call". The geometry is produced in content coordinates, independent of the viewport, so a scroll frame only needs to update the `u_viewOrigin` uniform: **no need to rebuild the instances**. This builder is called again only on content edits / zoom / exceeding the horizontal margin.

## Relation to other modules

- Upstream: the caller uses `runtime/timelineCanvasModel.buildSparseClipRenderModel` to produce `TimelineCanvasClipModel[]` (this module's `ClipInstanceClip` is structurally compatible with it), then hands it to this module to build the instances.
- Lateral reuse (**an explicit exception of the Spike**): the visual style reuses `buildTimelineClipVisualStyle` of `runtime/timelineCanvasStyle`, and the instance writing reuses `buildClipBodyInstance` of `runtime/timelineClipGlRenderer`. Both are existing, validated drawing contracts, and rewriting them would introduce visual drift.
- Downstream: the BOX mode of the GL renderer uploads and draws the instance buffer.

## Design constraints

1. The buffer is **reused across frames**: the `instances` returned by `build()` is a sliced view of the internal buffer (the valid range before `count`), and the caller must finish consuming it before the next `build()` (uploading it to the GPU is enough).
2. The separator seam is drawn only 0.5px (consistent with the existing Canvas2D / GL path): the right half is covered by the next clip, and drawing it full would produce a 1px thick seam.
3. In the existing implementation a group-active clip falls back to Canvas2D because its outer stroke extends beyond the rectangle; the Spike has no 2D fallback, so here it **still draws the block face with GL** (only lacking the outer stroke); the difference is recorded in the Spike report.
