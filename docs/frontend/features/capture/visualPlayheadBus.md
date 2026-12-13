# visualPlayheadBus.ts

Source: `frontend/src/features/capture/visualPlayheadBus.ts`

A **read-only broadcast** of the visual playhead (the 60 Hz interpolated value).

## Why it is needed

The right edge of the capture band must move together with the cursor, but their data sources previously differed by a factor of 12: the cursor is "host push + rAF interpolation", the band is the **200 ms poll** (`captureStore.POLL_MS`). The user saw the band jump forward one step every 200 ms — the "stutter".

## Why not props

`CaptureRangeLayer` is mounted in the timeline kernel view, while the ref of the visual playhead is held by `TimelinePanel` and written frame by frame through the `onFrame` of `TimelineTransportBridge`. Passing that ref down into the kernel view would change four layers of signatures, while only **one number** is needed.

## Why not subscribe to a store

`playheadSec` in the store is a **sampled value** (about 20–50 Hz with round-trip latency), not an interpolated one. Drawing the band's right edge with it would still stutter, just going from 5 Hz to 20 Hz.

A same-window high-frequency signal: a module-level single value plus explicit publish, not in React state (cross-window state belongs to the interaction slice), because its consumer is an rAF callback and not rendering.
