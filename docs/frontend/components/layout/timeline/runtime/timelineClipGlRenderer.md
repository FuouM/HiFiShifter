# timelineClipGlRenderer.ts

Source: `frontend/src/components/layout/timeline/runtime/timelineClipGlRenderer.ts`

The WebGL2 instanced renderer for clip bodies (P3).

## Main content

Draws the clip **body block faces** (header / body / leading overlap translucent area / separator line / adjacent separator seam / outline) with one **instanced** SDF rounded box: one instance record per clip, one `drawArraysInstanced` per frame.

## Purpose

Even though the Canvas2D path of `drawTimelineCanvas` is already batched (see `ac303963`), it still issues dozens of path fills and strokes per frame, and the rounded corners, outlines and separator seams all rely on the CPU generating geometry. After instancing:

- The CPU side only fills instance data one by one (pure Float32Array writes, no path building);
- The GPU side completes the block faces of all clips with a single draw call;
- Panning can directly reuse the already-uploaded instance buffer and only update the viewport origin (the same mechanism as waveform P2c).

## Coverage

**Block faces only.** Knobs / badges / text / fade curves / snap triangles still go through the Canvas2D detail layer (they are per-clip and gated by size, and are not the bottleneck).

## Relation to other modules (the **current** state, updated for the "render kernel is the only path" rework)

- Upstream: `timeline/kernel/scene/clipInstances.ts` (the kernel's clip instance builder) imports `buildClipBodyInstance` and `CLIP_INSTANCE_FLOATS` and hands the instances to this renderer to draw. It is **not** `timelineCanvasRenderer.drawTimelineCanvas`: that Canvas2D detail-layer path is called in kernel mode with `NOOP_GL_BODY_SINK` (see `timelineKernelHost`), i.e. the kernel itself is the producer of block faces.
- Horizontal: coordinates are consistent with the kernel viewport: absolute content coordinates, with the viewport displacement given by `originXPx / originYPx` (the same convention as `u_viewOrigin` of waveform P2c).
- Three other consumers share this module: `PianoRollPanel` and `timelineKernelHost` use `parseRgbaColor`; `clipInstances` uses `buildClipBodyInstance` / `CLIP_INSTANCE_FLOATS`. Note that offset constants such as `OFF_X/Y/W/H` are **module-private** (not exported) and are only for internal use in this file.
- Switch: **none**. The GL clip body is the only path; there is no runtime switch or Canvas2D fallback. The `PERF_GL_CLIP_BODIES_KEY` kept in the file is an invalidated old escape-hatch key (see its doc block).

## History (do not delete)

When this module was introduced it was a **visual** rewrite (the shader redraws rounded corners, outlines and separator seams), and the appearance could not be verified offline, so at that time it defaulted to the existing Canvas2D path and switched after real-machine A/B confirmation. The old implementation (including the block-face paths of `TimelineCanvasViewport` / `TimelineSurface` / `drawTimelineCanvas`) was deleted with the "render kernel is the only path" rework.
