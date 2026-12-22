# geometryCache.ts

Source: `frontend/src/waveform/geometryCache.ts`

The **reuse decision** of the waveform geometry cache (pure function).

## Main contents

Provides the decision "can the geometry built in the previous frame be reused directly by translation (`repaint()`)", together with the two pieces of data the decision depends on: the geometry's **build anchor** and this draw's **query**.

## Purpose: why this logic must be its own module

It is the lifeline of waveform performance — when the decision is true, a frame costs "one uniform update + `drawArrays`", **completely independent** of the clip count and the number of pixel columns; when false, the scene and geometry must be rebuilt (measured 400 clips / overview ≈ 10.8 ms). Logic that decides a difference on the order of 10 ms cannot hide in a React component's `useCallback` and be reasoned about by eye — it must be pinned by unit tests.

## Relation to other modules

- Upstream: `WaveformSurface.draw()` assembles `WaveformReuseQuery` from the current props.
- Production: after `buildWaveformScene` + `buildWaveformGeometry`, `WaveformSurface` records the `WaveformGeometryAnchor`.
- Dependencies: the row types of `sceneBuilder` and the amplitude-mapping types of `geometry` (types only).

## Recap of the geometry coordinate system (the premise of the decision)

Vertices are in **window-local coordinates** = content coordinates − the build window's top-left corner; screen position = local coordinates − viewport origin. So as long as the viewport still lies inside the build window, translation only changes `u_viewOrigin` once, and not one line of geometry needs recomputing.
