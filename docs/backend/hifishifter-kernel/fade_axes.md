# fade_axes.rs

Source: `backend/hifishifter-kernel/src/fade_axes.rs`

Host fade axes: the **measured** mapping between the seven shape presets and REAPER
`(curvature, S)`.

## Why this table is needed

The official header (`sdk/reaper_plugin_functions.h:2006-2015`) labels two sets of axes as
complementary ranges:

```text
C_FADE*SHAPE     int, 0..6, 0=linear     v7.80 and earlier
D_FADE*DIR       curvature, -1..1        v7.80 and earlier
D_FADE*DIR_NEW   curvature, -1..1        v7.81 and later
D_FADE*DIR2_NEW  S parameter, -1..1      v7.81 and later
```

It also notes that 7.81+ decides the shape by `DIR_NEW`/`DIR2_NEW`, but it exposes **no** public
fade evaluation function and does not say which `(curvature, S)` each of the seven presets maps to.
So this table was measured, not copied from documentation: the raw data is in
`tests/fixtures/fade-axis-7.82.json` (REAPER 7.82/x64, 50 samples).

## Shape of the table

The seven presets lie on two **orthogonal** axes: 0/1/2/3/4 are five points on pure curvature, and
5/6 are two points on pure S. No preset has both axes non-zero, so the new axes can express all
seven shapes completely; offering preset buttons on a new-axis host is feasible.

A cross-checkable side evidence: the default reading of a brand-new item is `SHAPE=1`, `c=0.5`,
`S=0`, exactly preset 1 of this table.

## Two traps to remember (both from the same measurement)

1. **The old `D_FADEINDIR` and the new `D_FADEINDIR_NEW` are not the same parameterization.**
   Writing the old axis and reading the new axis gives a remapped value (old `+-0.75` <-> new
   `+-0.6878`, old `+-0.25` <-> new `+-0.1831`), and vice versa (new `0.5` -> old `0`). **Never
   copy a value of one axis straight into the other**: the curve changes, silently.
2. **`C_FADEINSHAPE` is a derived reading in 7.81+, not writable state.** When `(c, S)` happens to
   land on a row of this table it reads back that preset number, otherwise it reads back `-1`; and
   it is a **many-to-one coarse classification** (measured: `(0.5, -1)` and `(-1, -1)` both read
   back 5). So it cannot be used for round trips; the authoritative state is `(c, S)`.

## `HOST_FADE_PRESET_AXES`

The values come from the `legacy_shape_only` case of the fixture: write only `C_FADEINSHAPE = k`,
read back `D_FADEINDIR_NEW` / `D_FADEINDIR2_NEW`. The `0.5` in the table is not "an exact half" but
the host's reading returned verbatim, so it is kept as is.

## `host_fade_preset_axes`

Why an out-of-range shape reports an error instead of being clamped: `C_FADEINSHAPE` is `0..6` in
the header, and the host silently turns an out-of-range written value into another shape (measured:
writing `5.1` reads back `SHAPE=7`). It is better for the caller to get `None` and report an error
than to silently produce a shape the user did not choose.

## `host_fade_preset_for_axes`

Display only: when the `(c, S)` the host reports is exactly a table row, the UI can say which
preset it is, instead of passing HFS's own curve off as one. Outside the table (the user dragged
the curvature slider, or the host's own continuous value) returns `None`, which is the normal case,
not an error.

## `HOST_FADE_DEFAULT_DIR`

Kept in step with the frontend `DEFAULT_FADE_DIR_BY_SHAPE` (`reaperFade.ts`). The semantics are
HFS's own `dir` axis: a preset curve must land on it to equal the preset itself. Switching shape
must reset to this value.
