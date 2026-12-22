# sceneBuilder.ts

Source: `frontend/src/waveform/sceneBuilder.ts`

Waveform scene building: projects clip metadata into draw segments of "screen rectangle + source time interval".

## Main contents

Clips the visible part of each clip to the current viewport, expands it by loop into several source tiles, then produces `WaveformSceneSegment[]` (screen rectangle + the corresponding source audio interval) and `WaveformSceneMarker[]` (loop-boundary / media-boundary markers).

## Purpose

The waveform geometry layer (`geometry.ts`) only consumes the screen rectangles produced by this file and no longer touches the clips' time semantics; all the complexity of loop, reverse, playbackRate and multi-take lanes is converged here.

## Relation to other modules

- Upstream: `WaveformSurface` calls `buildWaveformScene()` with `TimelineAxis` on every draw; `TimelineWaveformSurface` / `PianoRollWaveformSurface` assemble `WaveformSceneRow[]`.
- Lateral: **all time↔pixel conversion must go through `timelineAxis.ts`**. This file uses the viewport coordinate system (`secToViewportPx`), which differs from the clip-body canvas's content coordinate system by `scrollLeftPx`; the axis guarantees the two are strictly from the same source.
- Downstream: `geometry.ts` samples the mipmap per pixel column to generate vertices.
