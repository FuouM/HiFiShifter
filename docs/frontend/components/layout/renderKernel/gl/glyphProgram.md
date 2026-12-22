# glyphProgram.ts

Source: `frontend/src/components/layout/renderKernel/gl/glyphProgram.ts`

Timeline render kernel · glyph-quad program (glyph texture quads)

## Main content

Encapsulates a WebGL2 program of "unit quad + instancing + atlas texture": the vertex shader expands per instance rectangle and subtracts the viewport origin; the fragment shader uses the texture alpha as coverage and multiplies it by the instance colour to output a **premultiplied** result (the same blending as the sdf-box program).

The program is bound to the WebGL context that created it; `GlRasterTarget` only describes sizes and does not switch contexts.

## Purpose

All text (clip names, gain / rate, badge labels, ruler ticks, track-header text) is drawn by this program in one draw call. A scroll frame only needs to update `u_viewOrigin` — like block faces and grid, text is also part of "scrolling with zero redraw".

## Relationship with other modules

- Upstream: `gl/glyphQuads` produces the quads; `glyph/glyphRasterizer` provides the atlas pixel data.
- Dependency: `glContext` provides gl and the rasterisation target; `instanceBuffer` provides the capacity policy.

## Design constraints

1. **Single-page atlas** (Spike limitation): this program holds one texture; multi-page atlases (`maxPages > 1` of Task 4) are not supported yet, and when the page capacity is exceeded the caller should stop adding glyphs (recorded in the Spike report).
2. Texture format: the rasterising side draws glyphs in white (see glyphRasterizer), so the fragment only needs `tex.a × color` — colour is decided entirely by the instance, and one glyph can be reused for text of different colours.
3. Premultiplied alpha output + `blendFunc(ONE, ONE_MINUS_SRC_ALPHA)`, the same as sdf-box; the blend state is set before every draw (each program is responsible for its own, avoiding state leakage across programs).
4. **Page edge length consistency**: `sizePx` of `uploadAtlas` must equal `atlasPageSizePx` of `buildGlyphQuads` (the only source is `GlyphRasterizer.pageSizePx()`); when inconsistent the uv is shifted as a whole and samples neighbouring glyphs (garbled text), so this throws directly instead of silently accepting.
