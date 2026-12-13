# useDevicePixelRatio.ts

Source: `frontend/src/hooks/useDevicePixelRatio.ts`

Subscription entry for the device pixel ratio (DPR).

## Main contents

Two forms of the same capability:

- `subscribeDevicePixelRatio(cb)`: imperative subscription (for non-React render paths such as the kernel host);
- `useDevicePixelRatio()`: the React form, returns the current dpr and re-renders on change.

## Purpose

A DPR change (browser zoom / dragging the window to a display with a different scale / changing the system scale) does **not** trigger `ResizeObserver` — the latter observes the CSS layout box, and a pure DPR change does not change CSS size. So every canvas that "rasterizes by dpr" must subscribe additionally, otherwise it stays on the old dpr's backing store and geometry (blurry picture) until the next interaction or scroll restores it.

## Implementation point: why re-binding is mandatory

A `(resolution: N dppx)` query fires only once, when dpr **leaves** N; if the callback kept using the old query, the second zoom would never be notified. So after every trigger it re-subscribes with the new dpr.

## Relation to other modules

`readDevicePixelRatio` comes from `utils/devicePixelLine` (the same fallback semantics). The waveform surface, the timeline kernel host, the parameter editor panel and the vibrato canvas share this module, replacing each one's hand-written matchMedia logic.
