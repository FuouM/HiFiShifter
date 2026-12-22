# instanceLayout.ts

Source: `frontend/src/components/layout/renderKernel/gl/instanceLayout.ts`

Timeline render kernel · instance buffer layout (single source)

## Main content

Defines the field offsets of 25 floats per instance, the instance-mode constants, and the write function for "flat rectangle instances".

## Purpose

The instance buffer is a bare `Float32Array`: once a field offset drifts between the writing side and the reading side (GL attribute binding), nothing reports an error — it just draws wrongly. So the offsets must have only one source — this file. The offset values are **item-by-item identical** to the `OFF_*` constants of the existing `runtime/timelineClipGlRenderer` (copied in the Spike stage, merged into a single source in stage 1).

## Relationship with other modules

- Upstream: `scene/gridInstances` produces `FlatInstance`, and this file writes it into the buffer; `scene/clipInstances` reuses the existing `buildClipBodyInstance` to write BOX instances.
- Downstream: `gl/sdfBoxProgram` binds attribute pointers with the same set of offsets.
- Independence: pure logic, depends on neither WebGL nor DOM, and can be unit-tested directly.
