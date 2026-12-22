# mixdown/resample.rs

Source: `backend/hifishifter-kernel/src/mixdown/resample.rs`

## `build_loop_tiled_segment`

Loop source mapping, with `f` the consumed source frame index inside the segment:
forward `idx(f) = floor_mod(anchor + f, total)`, reverse `idx(f) = floor_mod(anchor - 1 - f,
total)`. The forward anchor is `round(source_start * in_rate)`, the reverse anchor
`round(source_end * in_rate)` (exclusive end). Crossing the file boundary wraps to the other
side, i.e. "loop the original audio file", consistent with the REAPER Loop source. The output
stays in natural time order (the reverse direction is already expressed by the decreasing
indices, so callers need not reverse the whole output).

Implementation: between wrap points the source index is contiguous, so the function copies
whole runs to the boundary with `extend_from_slice` instead of per-frame modulo + per-sample
push. For long outputs (many loop periods) the per-frame cost drops to memcpy level.
