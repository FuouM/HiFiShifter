# engine.rs

Source: `backend/src-tauri/src/audio_engine/engine.rs`

The audio engine: the command-processing worker thread, the meter thread, device switching
and the timeline-to-snapshot update handlers.

## `contain_command_panic`

Why the command layer must also catch panics: the audio callback and the Tauri command boundary
each have a `catch_unwind` (the render callback of `output_stream`, `common::guard_command`),
but the worker's `handle_*` functions run bare outside both. Once the worker thread panics it
disappears entirely while the sending side is silent on `SendError`, so every later
play/stop/seek is dropped silently and the transport is permanently dead without anyone
noticing. Catching the panic and keeping the thread completes the same discipline here.

Why `AssertUnwindSafe`: the worker's `EngineWorkerState` borrows a lot of loop-local mutable
state. After a panic that state may be inconsistent (half-updated snapshot, half-cleared cache),
but compared with "thread dead, transport silently broken" this risk is a clear net gain; it is
the same principle as `lock_or_recover` for poisoned mutexes.

## `AudioEngine::send`

The kernel-side host callback (`app_events::AppHostCallbacks`) cannot reach `AudioEngine`'s private
channel and can only come through this entry. It replaces the old `set_app_handle`: the handle no
longer travels over the command channel (now a pure-data kernel type).

Why `SendError` is only silent until the first one: while the worker thread is alive `send` does
not fail; a failure means the worker is gone (after a normal Shutdown, or died abnormally). The
former is normal noise of the exit flow (shutdown is set, stay silent); the latter is the only
on-site evidence of "the transport is dead and silent from now on". So only the first one reaches
the log, afterwards it stays silent (the gate prevents flooding).

## Retired snapshots keep count

`RetirementKeeper::new(8)`: why 8 and not 3. Background render swaps snapshots in **per clip**
(now throttled to once per 200 ms, see `SNAPSHOT_REFRESH_MIN_MS`), but an edit storm can still
produce several generations between two audio callbacks. When `keep` is smaller than the number of
generations between two callbacks, the oldest retired value is dropped on the publishing thread
while the real-time thread may still hold it, so the destructor lands on the real-time thread
again, exactly the pop this mechanism exists to avoid. 8 gives the real-time thread a generous
release window at a small cost: retired snapshots and `RenderedClipCache` **share** the `Arc`s of
the same PCM, so keeping more generations does not copy audio.

## `STREAM_STORM_QUIET`

How long a successful forced rebuild must survive before the fault counts as over. Why 5 s: in a
driver renegotiation storm a bad stream errors again within a few hundred ms after a rebuild,
while in normal use a stream breaking within 5 s of a rebuild almost never happens. 5 s makes the
rebuild rhythm during a storm converge to the backoff chain capped at about 2 s instead of one
full rebuild per error.

## `next_command`

Why the retry is synthesized as a command instead of sleeping at the failure site: the worker is
the only consumer of the command channel, and blocking there would miss even the user's Stop
(seen as "hangs for a few seconds before reacting"). `recv_timeout` hands the wait to the channel:
commands arriving before the deadline are handled normally, then the retry runs.

## `wait_for_output_stream`

Why not "return once a device exists": successful device enumeration does not mean a stream can
be built. Exclusive access, format negotiation failure and USB transients can all fail at
`build_output_stream` / `play`. The old implementation simply `return`ed in that case (thread ends,
command channel disconnected, the whole audio subsystem unavailable until restart); "stream built
successfully" is now part of the wait condition.

Why commands must be buffered, not dropped: at cold start the default device may not exist yet
(HDMI handshake, Bluetooth connection) while the frontend already sends `UpdateTimeline` /
`PlayFrom` / `SeekSec`. The old implementation swallowed them and reset `is_playing`, so after the
device appeared the engine had neither a timeline nor a playback position: pressing play gave no
sound, and a second press did.

## `EngineWorkerState::last_timeline`

Why `Arc`: there are two places where it is cloned whole, both hot paths:
`handle_rendered_clips_changed` (pushed once per **finished clip** by the render thread) and
`ScheduleDynLevelAnalysis`. With an `Arc` these clones become a refcount increment, while
`TimelineState` holds all clips / takes and the pitch/curve vectors of `params_by_root_track`,
which can reach MB size; each used to be a deep copy.

## `handle_stop`

Stop is not a reset to zero. `position_frames` keeps the real stop point and the next
`play_original` starts right from there. Previously the position was zeroed here, while a natural
end (`advance_playback_position`) froze the position, so one "stop" had two mutually exclusive
engine states: one answered the real stop point, the other answered 0. The engine therefore could
not be a reliable authority, the frontend had to carry its own anchor, and the anchor and the real
start point kept diverging.

File preview is the sole exception: its position is "offset in file + played" (`base_frames`
non-zero), with no "continue next time" meaning after a stop, so resetting to zero is more honest.

## `handle_default_output_device_changed` (transactional switch)

Why transactional: the old implementation did `stream.take()` to drop the old stream, then
committed the new sample rate and new identity, and built the stream last. Any failing step (USB
enumeration transient, exclusive access, format negotiation failure) left "old stream gone, new
stream None, identity already pointing at the new device": the watcher judged "unchanged" from then
on and there was no self-healing path, so the user saw the UI playing while sound was gone for good.

Why `is_playing` is held down first: once `play()` returns, the new stream's callback may start
reading shared atomics, which are still old-sample-rate-domain values before the commit (step 4).
With `is_playing` true the first callback block would sound with the old snapshot and old position,
heard as a pop at the instant of the device switch. Setting it to false makes the first blocks of the
new stream take the callback's "not playing" branch (digital silence, position not advanced), and
the end of step 4 restores playback by `was_playing`.

## `handle_rendered_clips_changed`

The only mechanism that releases "wait in place for render" (see
`EngineCommand::RenderedClipsChanged`): the render thread pushes once per Clip processed, the
worker swaps in a snapshot with the latest `rendered_pcm`, and the audio callback re-judges window
readiness in the next block; ready means playback starts or continues automatically.

It deliberately stays on the **minimal path**: it does not run `handle_update_timeline`'s
play/pause decision and pitch analysis scheduling side effects. The command is sent at high
frequency during a render pass (once per Clip), so it must be idempotent, side-effect free and
free of feedback loops.

## `track_render_settings_differ`

Synthesis algorithm and Compose both enter the render key directly (see
`build_rendered_hash_input`: the algorithm decides `renderer_id`, Compose decides whether the
vocoder chain is used), so a change of either must re-render the track group.

Why a separate function: these two are fields of `Track`, **not** in the clip-level comparison
(`render_shape_changed` only looks at clips, `track_params_affect_render` only at
`TrackParamsState`). If an item is missed, switching the algorithm is treated as "no change": the
cache is not invalidated, background pre-render does not start, and the user perceives "I switched
the synthesis algorithm and the audio did not change".

## `track_params_affect_render`

The common mix-level curves (volume / pan / dyn, including the old `hifigan_volume`) are
explicitly excluded: they are applied live in the mix stage, so a change should only swap in a new
snapshot and **must not** invalidate synthesis caches or trigger a background re-render.
Otherwise dragging volume/dynamics would keep interrupting the render thread and stall playback.

## `root_of`

The table-lookup version of `TimelineState::resolve_root_track_id`. The original walks the parent
chain on every call, allocating a `String` per hop and linearly scanning `tracks`, and it is
called repeatedly inside the **per-clip** loop; with a prebuilt `root_track_map` a lookup is O(1).

Why it is equivalent: `resolve_root_track_id` returns the id itself for an unknown track_id, so
`unwrap_or(track_id)` fills that in; an empty id returns `None`. Equivalence is pinned case by
case by `hifishifter-kernel/tests/root_track_map.rs`.

## `handle_update_timeline`

Step 0 builds an index of the old timeline first: three places below look up old values by id
(the deleted-clip test, clip-level parameter comparison, track-level render-setting comparison).
The original code scanned `old_tl.clips.iter().find()` / `old_tl.tracks.iter().find()` linearly in
place, so the whole function was O(clips^2) + O(tracks^2); in the middle of the function an
`old_clips_map` had already been built "to reduce later lookups from O(N^2) to O(N)" but did not
cover those two loops. Build once and reuse throughout.

A channel-mode change alters the conditioning semantics (render input / fan-out / engine read
mapping), at the same level as `reversed`; leaving it out of the comparison makes the engine layer
unaware of the change and no proactive re-render fires (user perception: changed the mode, audio
unchanged).

Same-path file replacement is detected through `duration_frames` / `source_sample_rate` and
`source_file_mtime` (the most reliable signal, updated by `replace_clip_sources` every time, even
if the file length is unchanged). A changed position on the timeline also changes the render
window: `start_frame` takes part in the key and the pitch curve window shifts with it. Missing it
makes the exact key after a move miss, and the miss falls back to the "latest render of the same
clip_id" pad, which plays the PCM of the window before the move.

Clip-level overrides (`extra_curves` / `extra_params`) follow `unwrap_or(&track)` either-or
semantics: their appearance/disappearance replaces the whole track-level parameter set while the
track parameters themselves are unchanged. Without comparing them, stale effective parameters
would keep hitting the cache.

### Track render-setting changes

Like `extra_params`, this is a "track-level change affecting the underlying synthesis output":
the whole group's cache is invalidated so that the edit enters background rendering at once.
Scenario: the user switches a track's synthesis algorithm (WORLD <-> NSF-HiFiGAN <-> vslib) or
toggles Compose. The criterion is `track_render_settings_differ`. Both take part in the render
key but are not in the clip-level comparison; without a separate check here `any_cache_invalidated`
would stay false when the algorithm is switched, and background pre-render would never start.

### Background pre-render trigger

It fires only when this `update_timeline` really invalidated a cache (avoiding a feedback loop);
`any_cache_invalidated` is set by the clip change detection above. Relationship between trigger
timing and the background pre-render switch (the switch only decides "whether edits trigger
automatically"):

- a render pass is already running: **coalesced restart** regardless of the switch, because the
  invalidation must be reflected in the re-render, or a waiting transport never gets results with
  correct parameters;
- no pass is running: start only when the switch is on **or the transport is playing** (waiting
  while playing needs render results to be released, see the wait-in-place contract).

When a render is already running, a coalesced restart is requested (no immediate cancel of the
in-flight render, so invalidation storms during loading / continuous edits do not interrupt it
repeatedly); the render loop decides at a clip boundary, by a quiet window, whether to upgrade to
a cancel.

### Dynamics (DYN) baseline

Dynamics is a **mix-level** parameter: it must work even with Compose off, so its analysis trigger
differs from pitch: whenever a root group has a valid dyn curve the baseline must be ready,
otherwise the gain degrades to 1.0 forever and the curve the user drew "makes no sound". What is
changed here is the `tl` about to be swapped in, so this snapshot carries the new baseline
directly; on a cache miss it joins the `needs_pitch_schedule` below for background analysis. The
mutable borrow of `tl` must finish before shared borrows such as `moved_clip_ids` are created.

Root tracks needing a baseline are those with **dyn already drawn** or the **dynamics panel open**
(registered by the frontend, see `pitch_analysis::clip_jobs::dyn_needs_level_analysis`); neither looks at
`compose_enabled`.

After the mutable borrow ends, the timeline is wrapped in an `Arc`: "store into last_timeline" and
all later `&tl` reads share one copy and `tl.clone()` becomes a refcount increment; the
`last_timeline.clone()` in `handle_rendered_clips_changed` likewise goes from "deep-copy the whole
timeline for every rendered clip" to the same +1.

### Which clips resend `clip_pitch_data`

The criterion is centralized in `clip_pitch_data_needs_emit`: the curve is cut to
`[start_sec, start_sec + length_sec)` and resampled before it is pushed, so **any** edit that
changes "which content plays / at which moment" (including **new** clips) must resend. The old
implementation had three inline criteria and missed two cases: a new clip (the right half of a
split) and "an edit that only changes `length_sec`" (Loop split). A missed resend leaves a stale
old curve in the parameter editor: the "pitch line ghost" the user sees.

The scheduling decision only answers "should the audio analysis rerun" and is separate from
"should the curve be resent": move / trim / split need no re-analysis (content cache hit) but all
must resend the curve (see the single emit point). Formerly a move went through one branch,
parameter changes another and MIDI a third, and the two cases (new clip, length-only change) fell
exactly into the seams between the three paths, which was the ghosting.

### pitch_orig assembly convergence guard

Any clip edit invalidates the root-curve assembly key (`pitch_orig_key`), but only two triggers
reconverge it: (1) the pitch-analysis-done callback of a clip, which does not come again if the
same source file has already been analysed; (2) the frontend fetching the "pitch" parameter frame
(scheduled on the side), which does not happen while the parameter panel stays on volume / pan or
another parameter. If both are cut, the assembly never converges, the background render's "input
stability guard" judges all clips of that root as not ready and skips them, and a playing
transport freezes in place and is never released (user perception: after switching away from the
parameter, edits do not trigger rendering, and switching back to pitch recovers it). This is
patched here, at the mandatory exit of `UpdateTimeline`, with one more scheduling: an unconverged
root is rebuilt on the spot, and a converged root is only a key comparison with negligible cost.

## `clip_pitch_data_needs_emit`

Why the criterion is the "visible window" and not the "source file": the curve is cut to
`[start_sec, start_sec + length_sec)` and resampled before it is pushed (see
`emit_clip_pitch_data_for_clip`); if any part of the window changes, the old curve no longer
corresponds to this clip.

The old implementation split this into three inline criteria and missed two cases:

- **new clip** (the right half of a split): everything was skipped when `old_clips_map.get(..)`
  was `None`, and a content cache hit does not go through the `ClipPitchReady` callback, so it
  never got a curve;
- **only `length_sec` changes** (Loop split: the left side "does not modify the source window"):
  it is not among the four compared items, so the left half kept the curve from before the split,
  which is **longer than the clip**.

Both missed resends leave an overly long old curve in the frontend cache; the parameter editor
does not clip per clip, so it drew the old content outside the clip (the "pitch line ghost" users
reported).

Why bit equality and not a tolerance: this answers "did the user touch it", not "can the values be
treated as the same": stored values are exact, and optimistic intermediate-frame values never go
through this path.

## `build_clip_pitch_data_payload`

Why only a few lines are left: curve construction (cut by window + resample, MIDI reference
blocks, reverse flip) and the "should resend" criterion both live in the kernel
(`pitch_analysis::curve::build_clip_pitch_curve` / `pitch_analysis::curve::clip_pitch_data_needs_emit`). The plugin must
emit the same curve, and two implementations would sooner or later drift; the symptom of drift
("right in the app, wrong in the plugin") is the hardest kind to track down.

## Meter thread notes

- Bus stall fallback (pause / stream stop): the RT callback returns silent at `is_playing=false`
  and no longer publishes, so the bus generation freezes. If the peak of the last block before the
  freeze has not been consumed by this thread, the `bus_advanced` merge above would write the
  non-zero block peak kept in the slot back into the meter_state that was just cleared by idle, and
  the generation never advances again, so the level meter freezes on the last peak ("pause does not
  fall back"). After a stall longer than `METER_STALL_FALLBACK` the instantaneous peak is zeroed
  and resent once, which heals regardless of the timing of the last block and idle; peak hold
  (max) and the clipping flag are left untouched. During normal playback the bus advances every
  block, so this branch never fires.
- Track count above the bus capacity: the meter silently fails for out-of-range tracks
  (`slot_peak` returns 0). This is an "invisible half failure" that must be reported at least
  once; otherwise users only report "meters of tracks 65+ do not move" and nobody can attribute it.
- The global handle is fetched lazily: the engine is created in `AppState::default()`, before the
  Tauri setup registers the process-wide `app_events` handle. The original `SetAppHandle` command
  was removed when the kernel command channel became pure data, and the worker reads the global
  handle lazily, but the meter thread kept only the creation-time `None`, so the `track_meter`
  event was never emitted (audio normal, all track levels stuck at -inf).
- The watcher is started only after a stream that can really play exists (use its identity as the
  baseline). The other way round (watcher guessing the baseline itself) makes the two baselines
  out of sync: the worker built a stream on another device while the watcher thinks "unchanged",
  and the real switch is missed forever.

## Device-switch failure handling

A failure must be retryable. The old implementation only logged and returned; at that point the
old stream was already dropped, the new stream was None and the identity had been committed to the
new device, so the watcher judged "unchanged" forever, the user was permanently silent and there
was no self-healing path. A forced retry is now scheduled (exponential backoff capped at 2 s)
while all commands keep being processed.

Storm throttling: `err_fn` sends a force for every stream error, and one successful rebuild does
not prove that the fault is over: a driver renegotiation loops "rebuilt, then immediately broken",
each lap being a full `build_snapshot` + stream churn, while the backoff was reset to 250 ms at
every success, forming an unthrottled hot loop. There is exactly one criterion: only when the last
successful forced rebuild **survives the full `STREAM_STORM_QUIET`** does the fault count as over
and the backoff reset. A force arriving inside a storm is dropped as redundant if a retry is
already scheduled; otherwise one is scheduled at the current backoff, at the same rhythm as
failure retries.

## Stretch worker panic isolation

One layer of panic isolation per task: if a panic in the middle of a task were not handled, the
key in inflight could never be removed, and the clip would never be queued for stretching again
(the UI stays on "stretching"). After `catch_unwind` the key is removed and the done event is
re-sent: the worker and the command queue are both alive. It is the same discipline as the audio
callback's `catch_unwind` (`output_stream`). The source path and key are taken out before the
closure: the closure's success path moves the key into `StretchReady`, and the panic branch still
needs it to remove the inflight entry and write the log.

## `AudioEngine::play_file`

Why `allow(dead_code)` stays: the whole `PlayFile` command path is still fully kept: the variant
`EngineCommand::PlayFile` is defined in the **kernel's command vocabulary**, and
`handle_play_file` and the dispatch arm are in place; only the one UI caller is missing. Deleting
the entry without touching the vocabulary would make the dispatch `match` non-exhaustive, and
deleting the vocabulary is a kernel API change beyond "clean up dead code". When the preview
feature is reconnected, this path need not be rebuilt.

## `AudioEngine::position_sec` and `play_from_current`

Why it is the single authority: there were two candidate sources of playback position: the engine's
`base_frames + position_frames`, and `playheadSec` in the frontend's Redux. The latter is
extrapolated from 30 Hz polling (including IPC round-trip latency) and naturally lags the truly
audible position by one beat; passing it back to the backend as the start anchor bakes this error
into every playback. So `play_original` always reads this, and the frontend no longer takes part in
start decisions. Timeline playback's `base_frames` is always 0 (positions are expressed in
absolute frames); only file preview's `base_frames` is an offset, and the sum of the two is "the
moment currently heard".

Why the reading of `position_sec()` is not used to start: that reading bypasses the command order:
a `SeekSec` / `UpdateTimeline` still waiting unapplied in the worker queue is invisible to it, and
starting from it would override an in-flight seek and drag the cursor back. `PlayFrom { sec: None }`
resolves the position only after the worker has applied all earlier commands, so the start point
comes from engine facts only (see `handle_play_from`; the `Some` branch is covered by worker-level
tests). The caller is responsible for confirming that the current session target is the timeline;
a file preview's base is a file-domain offset.

## `invalidate_sample_rate_bound_caches`

Why everything must be cleared instead of "letting them expire naturally": the decode / resample
caches are indexed by `(path, out_rate)`, so entries of the old sr can never hit and only waste
budget; the stretch cache is the same (`StretchKey.out_rate`); the whole-clip render cache is
indexed by `clip_id`, but its content is **PCM rendered at the output sample rate**, so leftover
entries would be taken as hits and play out at the wrong speed and pitch.
