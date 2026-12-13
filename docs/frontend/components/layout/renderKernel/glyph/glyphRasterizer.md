# glyphRasterizer.ts

Source: `frontend/src/components/layout/renderKernel/glyph/glyphRasterizer.ts`

Timeline render kernel · glyph rasterisation (offscreen Canvas2D → atlas)

## Main content

Uses an offscreen Canvas2D to draw a single character, scaled by `dpr`, into the specified slot of the atlas, and provides text measurement (for `glyphLayout`) and page pixel reading (for texture upload). Glyphs are drawn in **white**, and the colour is decided by the render-side instance (see constraint 2 in the file header of `gl/glyphProgram`).

## Purpose

The single WebGL2 renderer has no `fillText`, so text quality can only be preserved through "Canvas2D rasterisation + texture sampling": moving the browser's already-proven glyph rendering results into the atlas keeps the text appearance consistent with the existing implementation.

## Relationship with other modules

- Upstream: the kernel renderer creates this instance in the assembly stage; `glyph/glyphLayout` gets measurement injected via `measure`.
- Downstream: `gl/glyphProgram.uploadAtlas` consumes the pixel data of `readPage`.
- Dependency: `glyph/glyphAtlas` provides slot allocation.

## Design constraints

1. **Rasterise per dpr**: after dpr changes it must be rebuilt as a whole (glyph bitmaps correspond one-to-one with physical pixels, and after a dpr change the old atlas would be sampled into blurry glyphs). The caller is responsible for discarding this instance when dpr changes.
2. The cache key is `(character, font)`, the same key space as the measurement cache of `glyphLayout`.
3. When the atlas is full (`allocate` returns null), `acquire` returns null, and the caller should skip that glyph and stop requesting further — this module does no eviction (eviction would break already uploaded uv).
