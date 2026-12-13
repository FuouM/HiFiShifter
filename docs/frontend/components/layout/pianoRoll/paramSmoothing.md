# paramSmoothing.ts

Source: `frontend/src/components/layout/pianoRoll/paramSmoothing.ts`

Unified algorithm layer for the bottom parameter panel's "smoothness".

## Background

The "smoothness" slider (edgeSmoothnessPercent, 0-100) originally drove three mutually inconsistent implementations at once:

1. Edge fade of selection edits (transpose / set pitch etc.) — the "anchor straight-line slide" inlined in PianoRollPanel;
2. Edge fade of the selection drag path — a second implementation duplicated line by line in usePianoRollInteractions;
3. The "smoothing" op / right-drag press-down / auto smoothing after drawing — multi-pass box-kernel averaging.

The three were mutually inconsistent in dimension (% of selection length vs number of frames), kernel shape (straight line / box), and boundary behavior (truncated window, bridging across unvoiced), and there was a sentinel-corrupting bug that "mixes unvoiced-frame pitch=0 into non-zero".

This module converges to two primitives:

- applyEdgeBlend: edge crossfade in delta space (curve × curve, C¹/C² weight profile);
- smoothCurveGaussian: a single Gaussian-kernel convolution (mirror boundary, unvoiced segmentation, median pre-clean).

All time parameters are defined in milliseconds and converted to frames via framePeriodMs, decoupled from the project/model frame period.

## Composability

Edge fade is expressed in delta space: out(f) = base(f) + w(f)·(edited(f) − base(f)), where w is a monotone weight profile centered on the boundary with halfSpan frames on each side (selection inside → 1, outside → 0). When the same edit is applied repeatedly to the same selection, each time's w·delta adds linearly — k edits of +2 transpose and one edit of +2k transpose produce exactly the same transition band outside the selection (the old anchor slide would accumulate distortion).
