# sdfBoxProgram.ts

Source: `frontend/src/components/layout/renderKernel/gl/sdfBoxProgram.ts`

Timeline render kernel · sdf-box program (instanced rounded boxes / flat rectangles)

## Main content

Encapsulates a WebGL2 program of "unit quad + instancing": the vertex shader expands the quad per instance rectangle and subtracts the viewport origin (`u_viewOrigin`); the fragment shader uses a rounded-box SDF to draw region colour blocks / strokes / divider gaps, and flat-rect mode (`i_mode > 0.5`) outputs the colour directly.

## Purpose

Grid lines, track dividers and clip block faces share the same program and the same instance buffer — the layering order of grid and clips is expressed by "the order of instances in the buffer", so a single `drawArraysInstanced` completes the whole bottom layer (the main contributor to the < 10 draw calls target).

## Relationship with other modules

- Upstream: `scene/clipInstances` produces clip instances of 25 floats/instance; grid instances (`FlatInstance`) are written by the caller in the same layout.
- Dependency: `glContext` provides the gl object and the rasterisation target; `instanceBuffer` provides the capacity policy.
- Downstream: `renderLoop` calls `render` / `repaint` inside rAF.

## Design constraints (consistency with the existing runtime/timelineClipGlRenderer)

1. The instance layout (25 floats/instance, offsets see the OFF_* constants) matches the existing GL renderer; the shaders are modelled on the existing implementation, but **one GLSL ES 3.00 violation has been fixed**: vertex inputs cannot be declared as arrays (`in float i_rect[4]`), so `in vec4 i_rect` packing is used instead — the ANGLE/Metal backend on macOS rejects compilation outright (`cannot declare arrays of this qualifier`), making the whole program creation fail. The existing implementation has the same problem (after failing, it is caught by the upper layer and silently falls back to Canvas2D), and it must be fixed together when stage 1 merges into a single source.
2. Scroll frames call only `repaint()`: the instance buffer is **not re-uploaded**, only the `u_viewOrigin` uniform is updated — this is where "scrolling with zero redraw" lands at the GL layer.
3. `u_resolution` uses the drawing coordinate size recomputed from the rasterisation target (see glRaster), guaranteeing coordinates map 1:1 to physical pixels.
4. The blend state is set by this program before every draw (premultiplied alpha + `ONE, ONE_MINUS_SRC_ALPHA`): WebGL's BLEND is off by default, and without setting it translucent blocks would become solid and the layering order would stop working.
