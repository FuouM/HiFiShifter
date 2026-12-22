# reaperFade.ts

Source: `frontend/src/components/layout/timeline/reaperFade.ts`

The mathematical core of REAPER-style Clip fade-in / fade-out curves (formula-level identical to Rust `fade_curves.rs`).

Changing either side requires synchronizing the other, and updating the golden anchor tests on both sides:

- Rust: `backend/src-tauri/src/fade_curves.rs`
- TS: `reaperFade.test.ts` → `golden values match rust anchor set`

## Model (derived from REAPER measurements, cross-validated with the seven default curvatures + visual linear points)

The seven presets are essentially **named anchors on the same continuous bending axis**:
`g_in(t) = t^e`, with the exponent e ∈ (0.08, 16] sliding along the axis:
e < 1 convex (fast start), e = 1 straight line, e > 1 concave (fast end);
the S family is the symmetric ratio curve `g(t)=t^a/(t^a+(1-t)^a)` (a≥1).

The curvature dir ∈ [-1,1] (REAPER D_FADEINDIR/OUTDIR) is normalized to a unified parameter u = σ·dir through the direction mirror σ (fade-in +1 / fade-out −1), and then drives the axis:

```
log2(e) = log2(p0) + k·(u − u0)
```

where (p0, u0) is the preset's anchor form, k is the axis slope, and z is its visual linear point (constrained by solving `log2(p0) + k·(z − u0) = 0` backwards). This precisely reproduces the measured behavior:

- The fast-start anchor is at u=0 (bend p≈0.45), the linear point is at dir≈±0.33, and pulling to the full ±1 is still a deep bend;
- The fast-end / steep fast-end anchors are at |u|=1 and the linear point is exactly at dir=0;
- The linear preset itself is the full-range view of this axis (its endpoint approximates the fast-start form).

When switching the shape, dir must be reset to the new shape's direction-dependent default (`DEFAULT_FADE_DIR_BY_SHAPE`).
