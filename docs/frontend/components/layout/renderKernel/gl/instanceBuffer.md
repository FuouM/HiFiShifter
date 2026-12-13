# instanceBuffer.ts

Source: `frontend/src/components/layout/renderKernel/gl/instanceBuffer.ts`

Timeline render kernel · instance buffer capacity policy

## Main content

Computes the target capacity of the instance buffer (`Float32Array`) when it must hold `neededFloats`: if the capacity is enough it stays unchanged, otherwise it doubles (`max(needed, current × 2)`).

## Purpose

During scrolling / zooming the number of visible clips fluctuates slightly (windowing boundary); if each time an exact allocation were made, GC pressure would return to "one large allocation per frame"; the doubling policy reduces steady-state allocations to O(log n). This is the capacity contract of the rendering hot path, made a separate module so it can be unit-tested.

## Relationship with other modules

- Upstream: `scene/clipInstances` (clip instances) and later grid / glyph instances share the same policy;
- Downstream: the GL renderer decides from it whether to reallocate the `Float32Array` and upload.
- Independence: pure function, depends on neither DOM nor WebGL.
