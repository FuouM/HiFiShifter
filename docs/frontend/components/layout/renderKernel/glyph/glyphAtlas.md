# glyphAtlas.ts

Source: `frontend/src/components/layout/renderKernel/glyph/glyphAtlas.ts`

Timeline render kernel · glyph atlas allocator (shelf packing, multi-page)

## Main content

Packs "width × height" rectangles into one or more pages of fixed-edge texture space, and returns the usable page index and rectangle position. It uses shelf packing: each page maintains several equal-height shelves, items are placed along x within a shelf; when the current shelf cannot hold one a new shelf is started; when the whole page cannot hold it a new page is opened.

## Purpose

The single WebGL2 renderer has no `fillText`, so glyph bitmaps must be pre-rendered into a texture atlas and then sampled by quads. Atlas allocation is a pure packing problem unrelated to WebGL / Canvas, so it is a separate module that can be fully unit-tested.

## Relationship with other modules

- Upstream: when `glyphRasterizer` needs the bitmap of some `(character, font)`, it first requests a slot from this module, then writes the bitmap into the corresponding page's texture region.
- Downstream: `glyphProgram` computes texture coordinates (uv) from the slots to assemble instances.
- Independence: pure logic, depends on neither DOM, WebGL nor React; units are unified by the caller (this module only does arithmetic).

## Design constraints

1. **No eviction**: this module only packs; the `(character, font) → slot` mapping and LRU eviction are the caller's (glyph cache) responsibility — packing algorithm and cache policy are separated so each can be unit-tested.
2. A `paddingPx` gap is kept between slots: if adjacent glyphs touch, bilinear texture sampling bleeds colour at the edges.
3. Allocation is **grow-only**: allocated slots remain valid for the lifetime of this module (when the caller changes pages or rebuilds the atlas it must discard this instance as a whole).
