# polylineGeometry.ts

Source: `frontend/src/components/layout/renderKernel/gl/polylineGeometry.ts`

Polyline geometry construction (pure function)

## Main content

Expands a series of content-coordinate points into a triangle vertex buffer that can be handed to WebGL2 for drawing; each vertex carries the **signed distance to the centre line** and the **accumulated arc length along the line**, for the fragment shader's sub-pixel anti-aliasing and dash phase.

## Purpose

The parameter editor's curve layers always went through Canvas2D's `stroke()`. After moving to GL they must take on three things `stroke()` used to do: **joins** (corner filling), **sub-pixel anti-aliasing** (line widths are non-integers such as 1.8 / 2.6 / 3.2), and **dash phase** (advancing by arc length). This module does only geometry and scalar computation, touches neither GL nor DOM, and can therefore be fully unit-tested.

## Corner joins: why "round fans" and not miter points (the root cause of a real defect)

The distance-field encoding requires each fragment's `across` to equal **its true distance to the whole polyline**. Per-segment quads hold this only within the segment: in the wedge on the outer side of a corner, the "nearest point on the polyline" is the vertex, so the true distance is the **radial distance to the vertex** — a radial field cannot be expressed by the linear interpolation of a triangle (this is also why a miter point cannot encode it correctly: it is the intersection of two offset lines, not an iso-point of the distance field).

The historical implementation filled this wedge with miter triangles using `across = ±offset`, with the result that:

1. The point lands on only **one side** (the `(n1+n2)` direction), and the other triangle degenerates to zero area (two of its three vertices are duplicates) — i.e. the comment "one triangle each for the left half + right half" disagreed with the code, which actually emitted only one;
2. So the **turn direction** decided on which side the gap appeared: for one direction the outer wedge had no geometric coverage at all, and for the other only a thin crack remained.

At the gap there is no ink, and what shows through is the canvas background (a near-black value in the dark theme), showing up as **randomly distributed black dots / rough edges** on the curve; scrolling or zooming re-projects the sample points and the set of gaps is rebuilt, so the "black dots disappear" — exactly the phenomenon users reported.

It is now a **round fan**: on the outer side of the corner, take several equally divided points on an arc centred on the vertex with radius `offset`, emit a family of `(b, rim_k, rim_{k+1})` triangles, and set `across(b) = 0`, `across(rim) = offset`. Since `|rim - b| = offset`, linear interpolation inside the fan gives exactly `across ≈ |P - b|` — **this is the true distance field on the outer side of the corner**. A gap is mathematically impossible, and it is independent of turn direction (positive and negative turns are mirror-symmetric).

Special note: the `miterLimit` parameter is **kept but no longer affects the geometry**. A round join is no worse than miter/bevel under any `miterLimit` (Canvas2D uses bevel as the fallback for over-limit points, and a round join is a more precise fill than bevel), so there is no need to degrade proportionally. The parameter is kept only so the caller's signature stays stable.

## Vertex layout

4 floats per vertex:

```
[x, y, along, across]
  x, y   — content coordinates (CSS px)
  along  — accumulated arc length along the polyline (CSS px), for the dash phase
  across — signed distance to the centre line (CSS px), for the fragment to compute coverage
```

Special note: the range of `across` is `±(lineWidth/2 + aaPadPx)`, **wider** than the geometric edge — the fragment needs pixels on the outer side to carry the coverage falloff. So the shader's coverage threshold must be passed in by the caller as an independent uniform (`lineWidth/2`) and **must not** be derived back from `max|across|`.

## Why vertices are not expanded to the exact outer edge

If each vertex were pushed out `lineWidth/2` along its normal, then at a corner "the intersection of the two edges' outer edges" and "the perpendicular distance from the centre line to that intersection" would no longer be equal, and one vertex could not satisfy both adjacent segments at once — the line width would change with the corner. Carrying a distance field lets the shader solve coverage independently for each fragment, and this is also the only way to express "non-integer line width + anti-aliasing + dashes" together.

## Relationship with other modules

- Upstream: the projection result of the curve (visible point sequence, content coordinates).
- Downstream: `polylineProgram` (vertex attributes → shader).
- Independence: pure function, depends on neither DOM, WebGL nor React.
