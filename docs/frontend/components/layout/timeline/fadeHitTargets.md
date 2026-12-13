# fadeHitTargets.ts

Source: `frontend/src/components/layout/timeline/fadeHitTargets.ts`

Geometry of the fade in/out "drag hit targets".

The interaction model follows mainstream DAWs (such as REAPER). The drag control is not the "whole fade region" but the two lines that are actually visible:

1. The envelope line: fade-in = a slope from bottom-left to top-right; fade-out = a slope from top-left to bottom-right;
2. The vertical edge line of the fade region: the rightmost side of the fade-in region / the leftmost side of the fade-out region.

This module discretizes the two lines into small axis-aligned Hit rectangles, which the DOM layer renders directly as transparent handles that can be pressed/dragged. Events in unhit areas naturally pass through to the clip body (dragging moves the clip).

The geometry is exactly the same as `timelineCanvasRenderer.drawFadeCurveStroke` (the **same** `visualFadeGain` + the bodyTop/bodyHeight convention), which guarantees "where it is drawn visually is where it can be grabbed".

## Why `visualFadeGain` and not `fadeGainSigned`

When the host is 7.81+, the canvas draws the host's `(curvature, S)` two-axis curve, whereas `fadeGainSigned` computes HiFiShifter's own `(shape, dir)` curve. The two are not the same parameterization (measured on a real machine). Laying out hit blocks with the latter would force the user to **leave the visible curve** to grab it, and the grab point would drift as curvature changes. This is exactly the form in which the invariant "what you see = what you can click" is broken.
