# gridInstances.ts

Source: `frontend/src/components/layout/pianoRoll/kernel/scene/gridInstances.ts`

Parameter editor kernel · grid instance building (pure functions)

## Contents

Computes the parameter editor's horizontal grid lines (pitch semitone lines / tick lines of the various non-pitch parameters), the **black-key row bands of the piano background** and the **scale-highlight accent lines** as rect instances in **content coordinates**, for direct upload to WebGL2 instanced rendering.

## Purpose

Phase 2 moves static layers to GL, on the premise that the geometry can be computed and tested independently of Canvas and DOM. This module only does arithmetic: value range → viewport y → device-pixel alignment → instance rect. It **must be value-for-value equivalent** to the Canvas2D path in `render.ts` (including the two different half-pixel orientations); otherwise after migration the grid would shift by half a device pixel overall — showing up as "blurry" lines, which is hard to attribute.

## Instance order is compositing order

`INSTANCE_MODE_FLAT` composites in buffer order; later writes cover earlier ones. The order of the pitch branch is fixed as "black-key band → grid lines → scale accent lines" (see `buildPitchGridInstances` special note 3) — a wrong order raises no error, it just draws wrongly.

## Correspondence with render.ts

- pitch branch → the original pitch grid branch of `render.ts`, which has **become the only implementation since that branch was deleted** (on the Canvas2D side `skipGrid` is always true, so that code is unreachable). The grid lines themselves are value-for-value equivalent to the old implementation's row loop; the equivalence is guarded by the combined comparison in the last section of `gridInstances.test.ts`.
- cents branch → `render.ts:741-766` (original line numbers; the file has since shifted forward as a whole because the pitch branch was deleted)
- degrees branch → originally `render.ts:767-793`
- formant branch → originally `render.ts:794-821`
- piano background / scale highlight → **no Canvas2D counterpart** (a new capability; the old Canvas2D highlight had only two paths, single scale and Tempo Map segments, the latter not migrated, see below)

## Known limitation

Scale highlight supports only a **single scale**: GL grid geometry is in viewport coordinates and has no timeline, so it cannot express the Tempo Map's segmented scales. See `buildPitchGridInstances` special note 5.

## Why NaN / Infinity are explicitly guarded

In the original implementation span was guaranteed finite by the caller, so it went directly into the `for` loop. This module runs on the render hot path; an upper bound of `Infinity` would **loop forever and freeze the panel**, so a non-finite span directly returns an empty array.

## Relationship to other modules

- Upstream: called by `pianoRollKernelHost` when geometry changes.
- Dependency: `isBlackKey` from `../../utils` (a dependency-free leaf module, safe to import from node unit tests).
- Downstream: instance buffer (`writeFlatInstance`) → WebGL2.
- Independence: pure functions, no dependency on DOM / WebGL / React; unit-testable in a node environment.
