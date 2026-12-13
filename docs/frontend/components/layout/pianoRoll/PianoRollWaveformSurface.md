# PianoRollWaveformSurface.tsx

Source: `frontend/src/components/layout/pianoRoll/PianoRollWaveformSurface.tsx`

Parameter editor (Piano Roll) waveform-surface adapter layer.

## Contents

Assembles clip peak entries into a single-row `WaveformSceneRow[]`, and wraps the parameter editor's horizontal zoom / scroll position into a `TimelineAxis` handed to the shared `WaveformSurface`.

## Purpose

The parameter editor and the timeline share the same waveform surface; this component is responsible only for the layout difference of the "single waveform band" and for constructing the coordinate projection.

## Relationship to other modules

- Upstream: `PianoRollPanel` passes clip peaks, width and scrollLeft / pxPerSec.
- Lateral: real-time viewport sync goes through `pianoRollViewportBus`; time↔pixel conversion is always provided by `timelineAxis.ts`.
- Downstream: `waveform/WaveformSurface`.
