# instanceTypes.ts

Source: `frontend/src/components/layout/renderKernel/instanceTypes.ts`

Timeline render kernel · instance data types

## Main content

Defines the "flat rectangle instance" built on the CPU side and consumed on the GPU side: position / size in content coordinates + RGBA colour. "Solid-colour rectangle" elements such as grid lines and track dividers share this structure; clip block faces use a wider dedicated instance layout (see `scene/clipInstances` and the BOX mode of the sdf-box program).

## Purpose

Separates "what instance data looks like" from the construction logic and the GL upload logic, with both sides sharing one type. The GL instance buffer is a bare `Float32Array`; once field order / meaning drifts nothing reports an error, it just draws wrongly, so the type definition must be unique.

## Relationship with other modules

- Upstream: scene-construction modules such as `scene/gridInstances` produce the instance arrays;
- Downstream: the GL renderer writes the instances into a `Float32Array` and uploads them (FLAT mode).
- Independence: pure type definition, no runtime dependencies.
