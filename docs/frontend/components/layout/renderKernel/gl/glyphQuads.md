# glyphQuads.ts

Source: `frontend/src/components/layout/renderKernel/gl/glyphQuads.ts`

Timeline render kernel · glyph quad construction

## Main content

Combines "laid-out glyph sequences" (the output of `glyphLayout`) with "atlas slots" into texture quads that can be drawn instanced: content-coordinate position + normalised uv + colour.

## Purpose

The single WebGL2 renderer has no `fillText`, so text must be assembled from texture quads. This module is the pure conversion layer "layout result → GPU instances": it does no table lookup and allocates no atlas; the slot query is injected by the caller (so it can be unit-tested without a DOM).

## Relationship with other modules

- Upstream: `glyph/glyphLayout` produces the glyph sequence; `glyph/glyphRasterizer` provides the slot query.
- Downstream: `gl/glyphProgram` writes the quads into the instance buffer and draws.
- Independence: pure function, depends on neither DOM nor WebGL.

## Design constraints

1. uv is obtained by dividing the slot coordinate by the **page edge length** (the only conversion point between atlas coordinates and texture coordinates).
2. When the slot is missing (the glyph has not been rasterised yet / was evicted because the atlas is full), **skip the glyph**: better to draw one character fewer than to allocate a placeholder texture for it (which would sample another glyph and produce garbled text).
