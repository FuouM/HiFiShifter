# mixdown/plan.rs

Source: `backend/hifishifter-kernel/src/mixdown/plan.rs`

## `ClipPlan`

Two places must agree on "will this clip decode?": the decode refcount (only paths used by two or
more clips are cached, which bounds peak memory) and the main mix loop. They used to be two copies
of the same skip conditions kept in sync by a comment, and a divergence silently inflated peak
memory. `ClipPlan::build` now resolves every clip once, before either consumer runs:

- `Ignored`: muted, inaudible track (mute / solo) or no source path. Not counted as considered.
- `Inactive`: counted as considered, but zero gain, invalid length or outside the render window.
- `Active`: carries the resolved parameters (gain, placement, total frames, sanitized playback
  rate, decode-cache key) both consumers read.

Building a plan is pure: it touches no cache, callback, log or cancel flag, so building all plans
up front does not change the order of any side effect in the loop. The per-clip progress report,
the cancel check, the `considered` counter and decoding stay in the loop at the same positions.
