# glyphLayout.ts

Source: `frontend/src/components/layout/renderKernel/glyph/glyphLayout.ts`

Timeline render kernel · glyph layout (text splitting and measurement cache)

## Main content

Splits a piece of text into a glyph sequence of "per character + x offset + width", for glyph-quad instanced rendering; when too wide it truncates and appends an ellipsis. Measurement results are cached by `(character, font)`, avoiding repeated `measureText` calls for the same batch of text every frame.

## Purpose

The single WebGL2 renderer has no `fillText`, so text must be assembled from glyph quads — hence a layout layer equivalent to the Canvas2D typesetting result is needed: the width still comes from the injected `measure` (in production the `measureText` of an offscreen Canvas2D), keeping text widths pixel-for-pixel identical to the existing implementation.

## Relationship with other modules

- Upstream: scene construction (clip names, gain/rate, badge labels, ruler ticks, track-header text) provides the text; the renderer assembly stage injects `measure`.
- Downstream: `glyphProgram` turns the glyph sequence + atlas allocation result into instances; `glyphRasterizer` caches glyph bitmaps by the same `(character, font)` key (the two key spaces are identical, so they can share an invalidation policy).
- Independence: pure logic, depends on neither DOM, Canvas nor React; the measure function is injected by the caller.

## Mandatory constraints

1. Characters are split by Unicode code point (`for...of`), without handling grapheme-cluster combinations (emoji ZWJ, diacritics): clip names and UI text do not depend on combined glyphs, and the difference between rendering them apart and the browser's typesetting is negligible (YAGNI).
2. The layout result width is always <= maxWidthPx; when truncating, the final glyph must be an ellipsis (unless even the ellipsis does not fit).
3. The cache key is `(character, font)`, so a font change never reads an old value; the caller can invalidate by discarding the layouter as a whole (when dpr changes the font key should include dpr, see the convention of glyphRasterizer).
