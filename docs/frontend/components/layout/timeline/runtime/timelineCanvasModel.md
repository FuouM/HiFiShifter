# timelineCanvasModel.ts

Source: `frontend/src/components/layout/timeline/runtime/timelineCanvasModel.ts`

The sparse render model for the Clip body canvas.

## Main content

Converts the clip metadata visible inside the window into the pixel geometry needed for canvas drawing (`TimelineCanvasClipModel[]`), and decides which clips need an extra DOM overlay. It also produces the **optional** per-clip details (mute spans / lane separators / MIDI pitch polyline and wrap markers); their pixel projection must share a source with the clip geometry, so it is done here together.

## Purpose

The clip **body** is drawn by canvas (many, redrawn frequently), and only the selected / hovered / renamed / overlapping clips additionally render a DOM overlay to get interaction handles. This file is responsible for deciding this division of labor and producing the geometry.

## Relation to other modules (updated for the "render kernel is the only path" rework)

- Upstream: `timeline/kernel/host/timelineKernelHost` calls `buildSparseClipRenderModel()` when building a frame, and hands `drawClips` to `kernel/scene/clipInstances` to be turned into GL instances. The old consumers `TimelineCanvasViewport` (drawing) and `TrackLane` (deciding the DOM overlay) **were deleted with the old render path**; `overlayClipIdsByTrackId` therefore has **no production consumer** and is only still read by the benchmark script (in kernel mode there is no longer a DOM overlay layer in this division of labor). The same rework deleted `components/waveform/MidiPitchTrackCanvas.tsx`, so the MIDI pitch polyline was lost for a while; its pure math now lives in `features/midiEditor/pitchCurve.ts` (shared by three surfaces), projected by this file and drawn by `runtime/timelineCanvasRenderer`.
- Horizontal: all time↔pixel conversions always go through `timelineAxis.ts`; this file must not execute `sec * pxPerSec` itself, otherwise it would be misaligned with the waveform and grid.
