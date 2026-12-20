# tempo.rs

Source: `backend/hifishifter-kernel/src/state/tempo.rs`

The `TimelineState` tempo / project-timeline layer: tempo map normalization, time-signature
resolution, scale segments, project length and frame-count derivation.

## Why a separate file

Reading and writing the tempo map and the scale is a small, self-contained domain. The methods
were moved mechanically out of the giant `impl` block in `model.rs` with zero behavior change;
the type definitions still live in `super::model`.
