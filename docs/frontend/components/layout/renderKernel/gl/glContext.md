# glContext.ts

Source: `frontend/src/components/layout/renderKernel/gl/glContext.ts`

Timeline render kernel · WebGL2 context encapsulation

## Main content

Creates and holds the kernel's only WebGL2 context: sets the canvas physical size and `gl.viewport` from CSS size + dpr, and provides transparent clearing and resource release.

## Purpose

All drawing of the single WebGL2 renderer shares one context — this avoids multiple contexts (each has its own state machine and video-memory cost, and browsers have a context-count limit), and makes "one submit with draw calls in layer order" possible.

## Relationship with other modules

- Upstream: the host view creates it on mount and calls `resize` in the `ResizeObserver` callback;
- Downstream: programs such as `sdfBoxProgram` / `glyphProgram` share this context's gl object.
- Dependency: `glRaster.ts` provides the rasterisation parameters (pure logic, unit-tested).

## Design constraints

1. `alpha: true` + `premultipliedAlpha: true`: the canvas overlays the DOM and must be transparent; premultiplied alpha matches the existing GL renderers (fragment shaders output premultiplied colour).
2. `antialias: false`: all kernel edges are kept sharp by SDF / device-pixel snapping, and MSAA would only add bandwidth cost and blur 1-physical-pixel lines.
3. `preserveDrawingBuffer: false`: lets the browser discard the back buffer, lowering compositing cost; the kernel redraws everything every frame and does not depend on the previous frame's content.
