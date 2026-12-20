# glottal_rd.rs

Source: `backend/hifishifter-kernel/src/glottal_rd.rs`

Rd parameter of the LF glottal-source model: fitting and per-harmonic gain (the core of the
tension parameter).

## Contents

- `LfModel`: the Liljencrants-Fant glottal-flow-derivative model. It derives the model's
  timing parameters from Rd (Fant 1995 / Huber & Roebel 2014) and its spectrum (Doval &
  d'Alessandro 1997).
- `GlottalRd`: fits Rd from harmonic amplitudes, computes the per-harmonic gain when Rd
  changes, and interpolates between harmonics.

## Purpose

It is the physical model layer behind the "tension" parameter. Tension is not a direct
spectral tilt; it is interpreted as a change of the glottal source shape parameter Rd: the
smaller Rd, the more abrupt the glottal closure and the brighter ("tighter") the spectrum.
Tension edits therefore only reshape the harmonic structure, do not change f0 and introduce
no noise, and perceived loudness stays naturally stable (the first harmonic is always the
reference point and is not renormalized).

## Relationship to other modules

- `crate::rd_tension` drives it on the HNSep harmonic branch: fit the source Rd first, then
  compute per-harmonic gains for the target Rd from the tension and apply them at the harmonic
  positions of the target pitch.
- `HiFiGanStage` in `crate::renderer::chain` calls it before mel analysis so that the vocoder
  resynthesizes the new timbre.
- It is sample-rate independent: all computation is in normalized time (fractions of the
  period T0) and in the Hz domain.

## Provenance

Ported from OpenUtau 0.1.571-beta (MIT) `OpenUtau.Core/Analysis/LfModel.cs` and
`OpenUtau.Core/Analysis/GlottalRd.cs`. The LF model part of the latter is itself a port of
ciglet's (Kanru Hua, BSD-3-Clause) `cig_lfmodel_from_rd` / `cig_lfmodel_spectrum`. This file
is a Rust rewrite; algorithm and constants are kept, only data structures and names changed.

## Maintenance notes

- The Itakura-Saito distance of `Fit` and the 64-point grid plus parabolic refinement are a
  numeric contract: changing the grid range or density changes the timbre rendered by every
  existing project.
- The first-harmonic normalization of `FlowShape` underlies the "no renormalization"
  convention and must not be removed.

## `GlottalRd::flow_power_table`

The per-grid-Rd harmonic power shape (`FlowShape^2`, length `MAX_FIT_HARMONICS`) must be a
process-wide constant. The table does not depend on the input (at a given harmonic number the
LF shape is independent of f0, see `flow_shape`), but `fit` is called per frame. Computed inside
`fit`, every frame would rerun 64 LF spectrum evaluations (each with a Brent root find and 8
Newton iterations): measured 0.658 ms per frame, 99% of the total `fit` time, about 6.9 s extra
per minute of audio. OpenUtau computes it once with `static readonly double[][] flowPower`;
this follows that. It uses `OnceLock` rather than `const` because the contents need float
arithmetic that cannot be evaluated at compile time.
