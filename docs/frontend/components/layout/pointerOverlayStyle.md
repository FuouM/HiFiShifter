# pointerOverlayStyle.ts

Source: `frontend/src/components/layout/pointerOverlayStyle.ts`

Positioning style for pointer-following overlays.

## What it solves

The coordinates of such overlays come straight from the pointer, and `clientX` / `clientY` **carry fractions on screens with `devicePixelRatio > 1`** (HiDPI / system scaling of 125% / 150%; each frame the mouse may land at positions like 0.4). If fractional coordinates are given to `left` / `top`, the overlay gets a different **sub-pixel phase** every frame, the browser has to re-rasterize the text inside, and glyph antialiasing changes frame by frame — the user sees "the bubble follows the pointer but the text inside shakes", and **the row with the most text shakes most visibly**.

## Why a compositor-layer transform and not `left` / `top`

Putting the displacement into `transform` and declaring `will-change` makes the overlay an independent compositor layer: the text is rasterized once, and afterwards the compositor **translates that raster**, with no per-frame re-rasterization — the shaking disappears. The compositor also aligns the layer to **device pixels**, which is exactly the finest granularity needed for "text stays crisp".

## Why not `Math.round` to whole CSS pixels here

This was once fixed that way, with a **worse** result: rounding quantizes continuous displacement into 1-CSS-pixel steps, which on HiDPI are coarser than device pixels (at 125% scaling 1 CSS pixel = 1.25 device pixels), and the static rows in the overlay started to visibly jump. Crisp text requires landing on whole **device** pixels, not whole CSS pixels; leave that alignment to the compositor, do not coarsen it in JS.

## Why not round to device pixels separately

That would require reading `devicePixelRatio` and writing the fractional residual back into the style, while the compositor is already doing the same thing (and does it more accurately, because it knows the real scaling and snapping rules).
