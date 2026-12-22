# analysis.rs

Source: `backend/hifishifter-kernel/src/pitch_analysis/analysis.rs`

Root-track pitch job decisions. The module once held a full "incremental refresh + parallel
analysis + pitch fusion" pipeline (`build_timeline_snapshot`, `compare_snapshots`,
`determine_clips_to_analyze`, `analyze_clip_with_cache`, `process_single_clip`,
`compute_pitch_curve_parallel`, `compute_pitch_curve_with_incremental_refresh`,
`fuse_clip_pitches_optimized`, `compute_pitch_curve`). Pitch analysis later became "per-clip
full analysis + global cache + on-demand slicing at assembly time" (`cache` + `scheduler` +
`schedule`), leaving those functions without callers. They were still in the file and made the
`clip_pitch_cache` / `pitch_progress` modules and the `AppState` fields `clip_pitch_cache` /
`pitch_timeline_snapshot` look "in use", pointing memory investigations at the wrong cache.
They were deleted as a block; only the live `build_pitch_job` remains.

## `assembly_gate_open`

Invariant: the gate must cover the render gate. `pitch_editing::does_clip_need_processor_render`
being true means "rendering waits for the original line". If the analysis gate were false for
it, the render gate would wait for a task that is never scheduled: `pitch_orig_key` is never
set and the plugin stays in `pitch analysis pending` forever (user report: after switching
synthesis off, the lower-left corner kept showing "rendering"). So the gate must be true for
every cause of the render gate; the final fallback writes that invariant as code instead of
relying on two places being edited separately.

Why callers must not write their own predicates: previously the standalone App had one, the
plugin side another, and three copies gave opposite answers for the same root. The kernel's
copy is now the single authority and callers reference it.

## `pitch_analysis_can_run`

Whether the root's original pitch line will actually be produced.

Why it must be merged with the gate into one predicate: the invariant above (gate ⊇ render
gate) only fixes half of "gate waits, scheduler does not run". The other half is that no
backend can produce: the scheduler skips (`!fcpe_available && !dyn_needed`) while the gate
stays true, so rendering is pending forever and the user sees "drawn parameter lines have no
effect" plus a never-converging error in the status bar.

An unsatisfiable wait is worse than degraded output, which at least plays the unprocessed
audio. So "can be produced" must narrow the gate, instead of hoping the scheduler produces
something out of nothing.

Why it asks "can it still be produced" rather than "can it be analyzed": "can analyze" is
static. After analysis finishes without producing anything it stays true, and the gate waits
forever for something that will not come (user report: the status bar stuck on
"applying automatically", drawn parameter lines never took effect). "Still possible" subtracts,
from the static predicate, what the scheduler has already proven cannot be produced (source
file missing / analysis finished with no data). It directly reuses
`crate::pitch_analysis::clip_jobs::clip_pitch_analysis_can_be_produced`, the same function as the scheduler,
so "waiting" and "will produce" structurally cannot disagree.

## `root_pitch_assembly_pending`

The render gate's "wait for analysis?" predicate: `false` means there is no assembly task and
the caller must not mark rendering pending, otherwise a wait that no scheduled task can satisfy
would hang rendering. It shares `assembly_gate_open` with `build_pitch_job`, so "should the
analyzer analyze" and "should the gate wait" always agree; ANDing with `pitch_analysis_can_run`
guarantees "waiting" implies "will produce".

The cheapest check (a map lookup) goes first; the other two iterate the root's clips and
evaluate the render gate. In steady state (line already assembled) it short-circuits.

Stale is not "waiting": it means "the curve is from the previous layout but can be drawn and
rendered". Counting it as pending would let a pure geometry change stall the render gate
forever (see `OriginalPitchState`).
