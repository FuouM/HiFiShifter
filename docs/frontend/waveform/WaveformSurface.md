# WaveformSurface.tsx

Source: `frontend/src/waveform/WaveformSurface.tsx`

React entry of the waveform canvas (WebGL2 main path + Canvas2D fallback).

## Main contents

Assembles the viewport state needed for waveform drawing, schedules scene and geometry building, manages the renderer lifecycle (including WebGL context-loss recovery), and redraws synchronously when the viewport changes.

## Purpose

The timeline and the parameter editor share the same waveform surface; this component is the only adapter layer between them and the underlying renderer: it translates "row data + coordinate projection" into "scene → geometry → vertices".

## Relation to other modules

- Upstream: `TimelineWaveformSurface` / `PianoRollWaveformSurface` assemble `WaveformSceneRow[]` and pass in `TimelineAxis`.
- Lateral: all time↔pixel conversion is provided by `timelineAxis.ts`; when driven by the bus, this component derives the axis from the bus snapshot (`withAxis`), guaranteeing the same frame as the DOM content layer.
- Downstream: `sceneBuilder.ts` → `geometry.ts` → `surfaceRenderer.ts`.
