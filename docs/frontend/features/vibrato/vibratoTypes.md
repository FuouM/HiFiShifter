# vibratoTypes.ts

Source: `frontend/src/features/vibrato/vibratoTypes.ts`

Type definitions of vibrato presets.

## Core abstraction

Any vibrato waveform is normalized into a "sampling function over a unit cycle" (`CycleSource`) — parametric (shape + skew) and sampled (a cycle table folded from hand-drawing) share the same downstream pipeline: rendering, envelope, applying and drag preview need not distinguish the two.

## Unit conventions

- Depth is always stored in **cents** as the canonical unit, and converted by parameter family when landing on a concrete parameter (see `vibratoDepth.ts`). This way the same preset applied to pitch, dynamics or formant has an interpretable meaning.
- Rate has two modes, "by Hz" and "by cycles per whole segment": the former gives a fixed sound (the same timbre however long it is dragged), the latter gives a fixed count ("play 6 vibrato cycles in this segment").
