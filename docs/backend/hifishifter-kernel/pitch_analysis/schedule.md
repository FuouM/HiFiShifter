# schedule.rs

Source: `backend/hifishifter-kernel/src/pitch_analysis/schedule.rs`

Cache assembly and scheduling of the original pitch line: `assemble_pitch_orig_from_cache`
builds the whole line synchronously from the per-clip caches, `maybe_schedule_pitch_orig` is
the public scheduling entry.

## `maybe_schedule_pitch_orig`

Why it takes `&Mutex<TimelineState>` instead of the host `AppState`: same reason as
`maybe_schedule_dyn_orig`. It only needs "lock the timeline and mutate it + talk to the host
through the kernel exit"; taking `AppState` would drag the whole app-layer container (Tauri
handle, waveform cache, recording session...) into the kernel.

Single assembly entry: `crate::editor::pitch_ledger::assemble` computes three things at once:
curve, content key and layout key. The old implementation computed them three times (and the
layout key was overwritten elsewhere), which was the source of the whole class of "the key is
new but the curve is old" defects.

The key must still be the one just used: assembly and write complete under one lock with no
writer in between. The comparison stays because `ensure_params_for_root` creates the entry,
and creating it means no usable curve existed before this round.

Emit only on a real change (see `PitchOrigUpdatedEvent`): the frontend refetches the
parameter curve immediately on this event (`forceParamFetchToken` bypasses the 75 ms
debounce). Emitting unconditionally formed a closed loop "fetch -> event -> fetch": once a
round reached a full hit, every GUI parameter read triggered another read. The curve is a pure
function of (content key, layout key), so equal keys are necessarily the same curve.
Converging from "partial hit" to a complete one is a user-visible change (the dashed line goes
from translucent to solid) and must notify; afterwards it produces no second event.

Pending reference offset: only frames with an offset are written, because 0 in `pitch_edit` is
the sole sentinel for "no user target"; copying all of `pitch_orig` in would make the whole
root count as a user edit.

Full hit = assembly converged: the root's `pitch_orig_key` is set and the render key no
longer drifts. If the background pre-render skipped this root's clips because of the "input
not converged" guard (`BG_RENDER_PITCH_PENDING` set), it must be re-triggered here: a
full-cache-hit convergence produces no clip-completion callback, so without this the skipped
clips would never be rendered (opening a project would silently not pre-render, rendering only
on demand during playback). Same split as `handle_clip_pitch_ready`: consume and re-trigger
only when auto render is enabled; when disabled keep the flag for the waiting path during
playback. It goes through the kernel's host exit rather than `commands::playback`, which would
drag the whole `commands` chain (196 `tauri::` uses) into the kernel closure.

A partial hit must not overwrite the curve: `assemble_pitch_orig_from_cache` starts from
`vec![0.0; target]` and leaves the segment of a clip with a missing cache at 0. The old
branch still assigned the whole curve back, so the line showed a flat "this segment is 0" and
was overwritten with the true value after analysis: a visible flicker, and the call site is
`get_param_frames`, i.e. it happened on every GUI poll. The rule now: the curve is written
only on a **full hit**; a partial hit only updates readings and keys. The drawing side dims by
`pitch_assembly_partial`, which says "still waiting", not "this is 0".

The content key is no longer cleared (see `OriginalPitchState`): `None` only means "really no
original line yet". A partial hit has two cases with different handling:

- an earlier complete curve exists: keep it (drawable and renderable) and only invalidate the
  **layout key** so the next round certainly reassembles; this is `Stale`;
- never assembled successfully: the key stays `None` (`Absent`) and the gate waits as usual.

The old implementation always cleared the content key, so "stretch an item while the analysis
of one clip has not returned" turned the whole root line into "not assembled" and the render
gate stayed pending forever.
