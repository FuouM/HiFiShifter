# timelineCanvasRenderer.ts

Source: `frontend/src/components/layout/timeline/runtime/timelineCanvasRenderer.ts`

The Clip detail layer (Canvas2D) renderer.

## Main content

Draws clip details in **content coordinates** and submits block faces in batches: fade in/out curves / snap triangles / mute overlays / lane separators, as well as the pitch polyline and "▽" wrap markers of MIDI / pitch-reference blocks. The clip headers (knobs / badges / names) are not drawn here: `timelineClipHeaderRenderer.ts` draws them in viewport coordinates on a canvas of their own.

## Purpose

After the kernel hands the clip **body block faces** to GL (`glBodies`), this function is still called every frame as the Canvas2D detail layer (`kernel/host/timelineKernelHost.redrawDetails`). Content that needs to sit above the block faces always uses the "**last pass**" pattern: collect → wait until all block faces are submitted → draw uniformly (otherwise block faces of later batches in an overlap region would cover what was drawn earlier).

## Relation to other modules

- Upstream: `timelineCanvasModel.buildSparseClipRenderModel` produces the geometry and optional detail fields (`silenceSpansPx` / `takeLaneSeparatorOffsetsPx` / `midiPitchCurvePx` / `midiLoopMarkerOffsetsPx`).
- Horizontal: styles always go through `timelineCanvasStyle`; the pitch polyline math goes through `features/midiEditor/pitchCurve`; wrap marker drawing goes through `utils/loopRender.drawLoopMarkers`.
- This file **must not** do time↔pixel conversion itself (the model side has already projected; what it receives are CSS pixels).
