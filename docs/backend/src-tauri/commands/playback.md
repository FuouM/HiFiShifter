# playback.rs

Source: `backend/src-tauri/src/commands/playback.rs`

Playback and pre-render implementation behind the playback command facade: `play_original`
(foreground clip-level incremental pre-render plus real-time mixing), `start_background_render` /
`cancel_background_render` / `request_background_render` (start, cancel and restart scheduling of
the background pre-render pass), and helpers such as `collect_clips_needing_render` and
`render_single_clip`. `commands.rs` is the only external entry (`#[tauri::command]` may only appear
there); `commands/project.rs` calls `cancel_background_render` on new/open project; the
cancel-token abstraction lives in `commands/render_cancel.rs` (foreground and background renders
use isolated tokens).

## Where the scheduling state lives (`crate::render_scheduler`)

Since T3 the scheduling state is one object, `RenderScheduler` in
`backend/src-tauri/src/render_scheduler.rs`, with one instance `RENDER_SCHEDULER`. The request
side moved with it (`request_background_render` is `render_scheduler::request_render`,
`ensure_render_pass_running` is `ensure_pass_running`, `request_bg_render_restart` is
`request_restart`, plus the debounce thread). The pass itself stays here:
`start_background_render` is installed once at startup (`install_pass_starter` in `lib.rs::run`),
so neither the scheduler nor `audio_engine/engine.rs` depends on this file any more.

The sections below keep the old static names; each is now a field:

| Old static | `RENDER_SCHEDULER` field |
| --- | --- |
| `BG_RENDER_ACTIVE` | `active` |
| `AUTO_BG_RENDER_ENABLED` | `auto_enabled` |
| `BG_RENDER_CANCEL` | `cancel` |
| `CANCEL_EPOCH` (render_cancel.rs) | `cancel_epoch` |
| `BG_RENDER_RESTART_NEEDED` / `BG_RENDER_RESTART_REQUESTED_AT_MS` | `restart_needed` / `restart_requested_at_ms` |
| `BG_RENDER_PITCH_PENDING` | `pitch_pending` |
| `BG_RENDER_GENERATION` / `BG_RENDER_PASS_EPOCH` | `generation` / `pass_epoch` |
| `BG_RENDER_REQUESTED_AT_MS` / `BG_RENDER_SCHEDULER_ACTIVE` | `requested_at_ms` / `scheduler_active` |
| `BG_RENDER_SETTLE_TIMER_ACTIVE`, `BG_RENDER_SUMMARY_EMITTED_EPOCH`, `BG_RENDER_SUMMARY_REPORTED` | `settle_timer_active`, `summary_emitted_epoch`, `summary_reported` |
| `BG_RENDER_REQUEST_SEQ` | `request_seq` |

`BG_RENDER_DEBOUNCE_MS` and `BG_RENDER_RESTART_QUIET_WINDOW_MS` keep their names in
`render_scheduler`. The state machine is pinned by `commands/playback/tests/scheduler.rs`.

## `BG_RENDER_CANCEL`

Lifecycle contract: set and clear must come in pairs, or the flag sticks forever.

- Set **only** through `commands::render_cancel::request_global_cancel()` (it advances the epoch
  at the same time). Callers: `cancel_background_render` (only when a background render is really
  running) and the quiet-window escalation of the render loop (a restart request recorded by
  `request_bg_render_restart` that stayed pending past the window, escalated on the render thread at
  a clip boundary). Never `store(true, ..)` directly: the epoch would not advance and a new round
  would treat the flag as historical residue.
- Clear: at the start of `start_background_render`, on every exit branch of the background render,
  and in the disabled branch of `request_background_render` (safety net).

Historically the flag was set unconditionally. Because it was only cleared on the background
pre-render paths, with background pre-render disabled it stayed true forever after opening a
project, which aborted every later foreground `play_original` pre-render at its first checkpoint
after decoding (long audio never rendered). Foreground pre-render must not read this flag; it uses
the private token passed in through `commands::render_cancel::RenderCancelToken`, notified
explicitly by `cancel_background_render` through `cancel_all_foreground()`.

## `BG_RENDER_RESTART_QUIET_WINDOW_MS`

Incremental project load and continuous edits invalidate caches and request restarts every few tens
of milliseconds. The old "cancel on invalidation" implementation broke rendering after only two or
three clips per round (one project load produced 202 restarts over 4 minutes). With coalescing the
timestamp keeps refreshing inside the window and the current round is not interrupted; when the
storm ends the next round chained by the exit path renders the final state. A single edit delays
the restart by at most one window, which a "background" pre-render does not notice.

`request_bg_render_restart` therefore does not cancel the in-flight render: it sets the restart flag
and refreshes the timestamp. The render loop escalates to a real cancel through
`render_cancel::request_global_cancel()` only at a clip boundary after the request stayed pending
past the quiet window, and the exiting thread then starts a new round. After each round the exit
path chains the next one, so after a storm exactly one round renders the final state.

## `BG_RENDER_DEBOUNCE_MS`

Pitch analysis completion, cache invalidation and edit commits all request rendering, and during
project load these events arrive every few tens of milliseconds: in the first 1.5 s of one project
open **61 passes** were started, 53 of which processed only 6 clips and made no progress. Every pass
collects all pending clips (computing each render key, including the curve-slice hash), grows four
caches and spawns a thread, so an idle pass costs about as much as a real one. The debounce merges
several requests inside the window into one start. A request arriving after the window opens a new
schedule, so no request is swallowed.

## `RENDER_SUMMARY_SETTLE_MS`

The normal path reports the project-level summary directly when no clip was skipped for unfinished
pitch analysis in the round (see the end of `render_background_pass`). With clips that can **never
become ready** (missing source file, pitch analysis unavailable, ...) that condition never holds,
so a fallback exists: when no new pass completed for this long, loading is considered converged and
the latest accumulated values are reported. 3 s was chosen because during incremental load the
longest gap between two **completed** passes was about 2.2 s (the cadence of batch-wise pitch
analysis); the window must exceed it or it would report mid-load.

## `BG_RENDER_REQUESTED_AT_MS`

Different from `BG_RENDER_RESTART_REQUESTED_AT_MS`: the latter says "the in-flight pass needs a
restart" (consumed by the render loop at clip boundaries), this one says "no pass is running, start
one" (consumed by the scheduler thread). Mixing them would make the two quiet windows interfere.

## `should_follow_up_render`

The first round may skip clips whose pitch analysis was unfinished, and completion of that analysis
emits no new "cache invalidated" event, so a follow-up round renders them into the cache.

It must require real progress (`render_success_count > 0`): `collect_clips_needing_render` does not
exclude clips that already hit the render cache, so with an unconditional follow-up the clips that
can never become ready (pitch analysis unavailable, missing source, manual pitch edits on
non-synthesis tracks, ...) would keep `skipped_not_ready` above 0 forever, and every round would
read "render succeeded, follow up, all cache hits, follow up, ..." an endless background loop at
100% CPU that makes the whole app unresponsive. When a round produced no new render, another round
cannot progress either and must stop; afterwards the pitch-analysis completion event
(`handle_clip_pitch_ready` consuming `BG_RENDER_PITCH_PENDING`) retriggers it.

## `root_pitch_assembly_pending`

When clip pitch analysis lands, `maybe_schedule_pitch_orig` repeatedly reassembles the whole root
curve from per-clip caches (unready spans are zero-filled), and only the final "all hits" assembly
sets `pitch_orig_key`, so it is the authoritative signal that "this root curve has reached its final
value and the render key stops drifting". Deciding per root lets clips of **converged roots** render
at once (for example a fully cached project renders on open) without being delayed by the analysis
of other roots; clips of unconverged roots are unlocked root by root by the completion callback
chain. The preconditions stay aligned with `build_pitch_job`'s "needs assembly" decision (without its
expensive mix-timeline construction): a root without an assembly job is not pending, or rendering
would stall forever.

It calls the kernel directly. Previously a gate (compose / MIDI / adjustment / algo) was copied
here, with the kernel and plugin sides each having another copy: three criteria could disagree for
one root, showing up as permanently pending or premature rendering. Going through
`root_pitch_assembly_pending` removed the divergence.

Render-input stability guard: while a root's `pitch_orig` assembly has not converged, its clips are
skipped, because the assembly is a render-key input and entries rendered earlier would be
key-invalidated after convergence (a miss and re-render at playback, rendering one clip twice).

## `resolve_play_start_sec`

The playback position once had two candidates: the engine's `base_frames + position_frames` and the
frontend Redux `playheadSec`. The latter is a mirror extrapolated from 30 Hz polling (including IPC
round-trip latency); passing it back bakes the error into every start, and when the two diverge the
user sees "the cursor jumps after pressing play". Hence the start point has exactly one source.

It is only an estimate: the read bypasses command order, so `SeekSec` / `UpdateTimeline` still
queued in the worker are invisible to it. The real start point is resolved by `play_from_current` on
the worker in command order; this value only goes into logs, the response and the playhead
projection. It is a pure function for testability: invalid values (NaN / negative) become 0 so NaN
never reaches the frame counter.

## `play_original`

- The timeline is cloned under the same lock that reads the version: with separate reads, a
  concurrent checkpoint (unlock first, then bump the version) would pair an old timeline with a new
  version number.
- A file preview's position is not in the timeline domain: its base is an offset inside the file, so
  trusting it would take offset + elapsed as an absolute timeline position; `handle_stop` already
  zeroes it for preview stops, so only "preview still playing" has to be blocked here.
- Rendering demand is assessed independently of the background pre-render switch. The switch only
  decides **when** rendering triggers: enabled means render on edit (usually ready by playback),
  disabled means render on demand at playback. Behaviour during rendering is identical: the audio
  callback freezes on a not-ready window and playback starts or continues automatically once the
  render thread publishes the result.
- Idempotency: every play call seeks back to the anchor, so if the caller repeats the trigger
  (button + shortcut, double click, UI retry) the transport would be pulled back to the start
  point again, showing as "audio plays but the cursor does not move (stays at the anchor)" and
  "repeated trigger stacks playback". When already playing (timeline target) it returns at once,
  only ensuring that render demand is covered, and never seeks / update_timeline / set_playing again.
- Arm the transport immediately: when clips covering the start window are not ready, the audio
  callback waits in place (playing state, frozen position, silent output); the render thread pushes
  an engine snapshot refresh for every finished clip and the wait ends by itself.
- Start-wait pad suppression: clips still needing a render are registered as a whole for "pad
  suppression": until their current render is ready the snapshot must not fall back to an old
  version's pad, so start behaviour is identical to the first render and to the background switch
  (play when ready, freeze honestly when not), and the user never hears the previous parameters
  before a mid-play switch. `build_snapshot` lifts each entry when that clip's current render hits,
  so parameter edits in the middle of playback are unaffected (a miss then corresponds to "the
  previous render equals the content being played", and the pad is a zero-interruption switch). It
  must be registered before `UpdateTimeline` is queued for the first start snapshot to honour it.
- The playhead is not undo content and the no-op path must not write back. The write-back is only a
  **projection** (the position seen by project save / snapshot reads), not the start decision.
- Order must be update, then `play_from_current`: build the new snapshot first, then set the playing
  state atomically; the worker resolves the start after applying the update (and all earlier seeks).

## `log_render_key_drift`

A render key is an irreversible digest, so two hashes alone do not say "which input changed". But if
recomputing without one input finds an entry on disk, that input uniquely drifted between two
sessions; typical sources are ULP-level `pitch_orig` differences when pitch analysis switches between
GPU and CPU execution providers, or source mtime changes through copy/sync. This is the only
workable way to locate a "whole-library silent invalidation". It is only called at the "high" log
verbosity, since every miss costs several extra hashes (including curve slices).

## `clip_work_is_complete` / `retain_clips_needing_work`

Both conditions must hold (a pure function so both half-finished states are testable):

- `registered_hash == Some(current_hash)`: the current render key is registered. A mismatch means
  parameters changed (edit / undo / take switch), so it must re-render.
- `cached`: the entry of that key is really in the in-memory render cache. Registered without an
  entry means it was evicted by the byte-budget LRU, so it must re-render as well.

Conversely "cached but unregistered" must also re-render: the snapshot resolves through
`pending_rendered_keys` (see that table's contract), and a missing registration makes it treat an
already rendered clip as unrendered, so a waiting transport freezes in place forever.

Why `retain_clips_needing_work` exists: during project open pitch analysis completes in batches and
each batch triggers a render request (see `handle_clip_pitch_ready`), while every pass walks **all**
renderable clips again, finished ones included. A 465-clip project measurably ran **80 passes and
almost 20 thousand clip iterations**, most of them idle pure cache hits: two log lines per clip per
round and one full snapshot rebuild per clip (`refresh_rendered_snapshot`, an O(clips) engine
rebuild). Log spam was only the visible symptom; underneath were hundreds to thousands of pointless
snapshot rebuilds. Changed parameters make the key mismatch and cache invalidation removes the
registration, so in both cases the clip stays and is re-rendered: no real work is lost.

Lock rule: the registry lock and the render-cache lock must never nest. The render loop takes
"render cache lock, then registry lock" (`cache.insert(..)` followed by
`register_pending_rendered_key`); nesting in the other order here would be a cross deadlock.

## `render_single_clip`

Cancellation: do not read the global `BG_RENDER_CANCEL` inside this function. It is set
unconditionally by `cancel_background_render` (always called on new/open project) but only cleared on
background pre-render start/wrap-up paths; with background pre-render disabled it stays true forever
and makes foreground `play_original` pre-render "fail" at the first checkpoint after decoding, so
long audio does not render and playback degrades to the original. The cancel signal must be passed
in explicitly by the caller (see the head comment of `commands/render_cancel.rs`).

Stage logs: when render progress hangs at 0% the log must point at the step. One line per rendered
clip is the cap at the default level (`stage=begin` names the clip currently being rendered, so on a
hang the last line is the stuck clip). Finer sub-stage timings (decode / processor / HNSEP, which
repeat per channel fan-out) are trace-level information under the "high" log verbosity; unusually
slow clips additionally have the `[bg_render] clip N/M was slow` warning (see
`SLOW_CLIP_WARN_THRESHOLD`).

Segment construction: non-loop sources use the consumption-window model (`clip_playback_window_sec`,
consistent with mixdown and the realtime snapshot): forward window = `[ss, ss + len*r)`, reverse
window = `[se - len*r, se)`. The part of the window outside `[0, D)` renders silent; leading silence
follows the consumption direction (forward: the window start, reverse: the window end passing the
media end), and the negative lower edge of a reverse window must never be mistaken for leading
silence. Loop sources are generated from the complete media with whole-file modulo wrap-around
(forward `idx(f) = floor_mod(source_start + f, D_frames)`, reverse
`idx(f) = floor_mod(source_end - 1 - f, D_frames)`); a negative `source_start` is a wrap anchor, not
leading silence. `clip_leading_silence_sec` already divides by `playback_rate` (state.rs:151-163),
so it must not be divided again: double division scales the leading silence by 1/rate and makes
pre-render, mixdown export and the realtime engine disagree. For the reverse end only clamp to the
media duration (not `src_end_limit_sec`, whose `.max(source_start)` would push the anchor of a
split wrap window wrong in Loop mode). The anchor must use the **raw** `source_start_sec` (possibly
negative), consistent with the realtime engine's `rem_euclid` wrap (clamping to 0 would misalign
offline and realtime content).

Render-cache keys: the Loop key must encode the **actually consumed tiled range** (the same formula
as mixdown; this function has no export window, skip = 0 and consumed = the whole clip). A fixed
`[0, total_sec]` would make this function and the export windows of mixdown share one entry and
poison each other, since `get_or_compute` does not validate length/content. Input here has already
been channel-conditioned, so it is isolated from the realtime domain (raw stereo, mode applied at
mix time) with the `preconditioned` discriminant; offline Loop processes a "wrap-around tiled
segment", unlike the realtime domain (the whole file in natural order), isolated with the
`tiled_wrap` discriminant so they never poison each other.

Breath (HNSEP split + noise stem) is consumed only by the NSF-HiGAN renderer: snapshot mixing (the
`breath_curve` is attached only when `renderer_id == "nsf_hifigan_onnx"`) and
`track_requests_extra_processing` both gate on renderer kind. Switching a track's algorithm (for
example HiFiGAN to WORLD) does not clear `extra_params`; without the gate a leftover
`breath_enabled` would make WORLD/vslib rendering run a wasted HNSEP inference whose noise stem the
mixer would never use. The sole criterion implementation is `clip_breath_active`; the export-side
render-cache reuse gate shares it and both must use the same definition (a miss would make export
reuse a cached "harmonic + separate noise stem" product as the finished result).

Processor failure must never degrade to "unprocessed source audio". The old implementation only
logged, so `rendered` kept the original source, which was then written to the cache and played as the
render result: the user heard audio with no algorithm parameters applied at all, and that wrong
result was cached for a long time. Now it returns an error: the clip render fails, nothing is
cached, the transport keeps waiting in place, and a later request retries (it succeeds once the
session recovers).

Length alignment: why not a bare `truncate` / `resize`: the frame count returned by the vocoder
differs from `length_sec * sr` by rounding; a bare `truncate` cuts at a **non-zero-crossing** and a
bare `resize(0.0)` joins the content end directly to digital silence, both of which are steps
(clicks) occurring at every clip boundary. The kernel's single tail implementation is reused: a
~5 ms linear fade before the boundary so the cut lands near 0.

BreathNoiseCache length safety: the cached noise was generated for "the timeline length of the last
render (including playback_rate)". In theory `BreathNoiseCacheKey` already separates lengths through
`start_frame/end_frame/playback_rate`, but in extreme cases (stretch timing races, parameter
round-trips) an old noise of different length than the current `harmonic_only` may still be
fetched. Reusing it and truncating `harmonic_only` with `min(...)` would cut the tail PCM of the
current frame and silence the second half of a clip after stretching with breath enabled (bug fix,
2026-06-30). So a hit must be verified to have exactly equal length; otherwise it counts as a miss and
goes through the full miss path to regenerate the noise.

Single render on a miss (optimisation of 2026-07-18): the old code ran two full `render_variant`
calls (harmonic_only + unity_breath), i.e. 2x HNSEP + 2x HiFiGAN. Now one HNSEP separation and one
HiFiGAN suffice, with `noise = HNSEP_noise`: `unity_mix = hifigan(harmonic) + noise * 1.0` and
`harmonic_only = hifigan(harmonic) + noise * 0.0`, so the HNSEP noise output is used directly as
`breath_noise`, saving the second full ProcessorChain + HiFiGAN.

Per effective channel count the noise is separated and the HNSEP cache is prefilled: equivalent
mono separates the `(L+R)/2` downmix once with cache key channel 0 (identical to the existing
1-pass optimisation; the in-chain separation of the later `render_variant` hits the cache); true
stereo separates the L/R planes and prefills the cache key of each channel slot (hit per channel in
the chain), and the noise stem interleaves the two channels' noise so the breath layer is true
stereo too. If HNSEP separation fails (model missing / inference error) it degrades to non-breath
rendering: the outer layer has already skipped external stretching for breath, and a hard error would
leave the whole clip silent and waiting, which is far worse than "no breath".

If time stretching is done inside the processor (mel domain), the harmonic output has the length of
the **timeline** while the HNSEP noise stem is still at the **source rate** length; they must be
aligned before converting to stereo. The alignment must use the same stretch algorithm as the
harmonic: linear resampling would scale the breath spectral envelope by 1/rate (muffled when slowed
down, aliasing when sped up), which sounds like "the breath was not stretched correctly". The length
fallback (resampling may be one frame short for tiny inputs) also tail-aligns like the harmonic
branch: a bare cut / zero fill would make the breath layer vanish or join silence at one sample, also
a discontinuity.

## `stop_audio`

DAW pause semantics: on stop, the engine's current audible position (`base + elapsed`, the pause
point) is written back to `timeline.playhead_sec`. That field does not advance during playback (only
an explicit seek changes it) and stays at the start position of this playback; without the write-back
any edit after pausing would feed a full snapshot back and pull the frontend playhead to "playback
start". The Stop flow later overrides it with an explicit frontend seek back to the anchor. The
snapshot must be taken before `stop()` and written only when an audible position really exists
(otherwise a stop call while not playing, for example recording wrap-up, would write 0 into the
playhead). Only the field changes, with no undo checkpoint (the same as the playhead branch of
`set_transport`: the playhead does not take part in undo).

Frontend polling lags by up to one period (~33 ms) plus the round trip: audio keeps advancing after
the last sample. So the engine's exact stop position is returned with the response
(`stopped_at_sec`) and on pause the frontend syncs the visual cursor to it; otherwise the visual
position and the pause point recorded by the backend would differ, and any later edit feeding a
snapshot back would make the cursor jump right to the real position.

Both engine states with an audible position must be covered: (1) `is_playing = true`, a pause during
normal playback (`base + elapsed` is the pause point); (2) `is_playing = false` but `position > 0`:
the engine auto-paused when background pre-render met an unrendered clip. The audio callback has
already flipped `is_playing` to false, but `base + position` stays frozen at the real stop point
(position is only zeroed after `handle_stop`, so the two are distinguishable). That position must be
written back and returned too, so the frontend pause branch can align the cursor to the exact frozen
point (the last polling sample lags slightly); the old field at the "playback start position" stays
untouched and an edit feeding a snapshot back will not pull the cursor back.

The `target` condition in the criterion is required: the engine now **keeps** the stop point (a stop
does not mean zeroing, see `handle_stop` in engine.rs), so "position > 0" no longer equals "this
playback has an audible position": a transport that was already stopped stays at that position. If
one more Stop (or the stop of recording wrap-up) wrote back as before, it would overwrite the
playhead with a stale value. `target` is `Some` only during a playback session: it is cleared after
a user stop, while it is still `Some` when the audio callback auto-pauses (waiting for render), so
the two kinds of "stop" can be distinguished.

## `refresh_metronome_schedule` / `set_metronome`

The click table lives in the output sample-rate domain (`MetronomeClick.frame`). A device switch can
change 44.1k to 48k, after which every click of the old table lands at a wrong position (about 8.8%
early). Recording which sample rate the table was computed for lets the polling detect a mismatch with
one atomic comparison and rebuild. `ensure_metronome_schedule_matches_output` is called by
`get_playback_state` (30 Hz polling: aligned at most one polling period after a device switch) and
`play_original` (correct the moment play is pressed); normally it is one comparison (atomic load plus
integer compare) and only a mismatch rebuilds.

`refresh_metronome_schedule` rebuilds the click table from the current project (BPM / tempo map /
project length / snap grid), the project snap settings (swing) and the UI settings (subdivision mode).
Clicks are the grid lines drawn by the time ruler (aligned locally per segment, including realignment
at every change point and swing offset); clicks coinciding with bar lines are accented, consistent
with the tempo-map semantics. Grid mode takes the step from the **project** snap grid
(`ProjectState.grid_size`, the same source as the time ruler); `UiSettings.grid_size` is a stale field
no UI path writes and must not be used. It is called at playback start (so it matches what is really
heard) and when the tempo map / grid / time signature / swing / metronome settings change; building
takes milliseconds, so no background thread is needed.

`set_metronome` (frontend metronome button / settings menu / fine volume wheel adjustment): persistence
goes through the generic `save_ui_settings` channel (the frontend `updateMetronome` debounces it);
this command only writes back the settings cache, applies the configuration to the engine at once and
rebuilds the click table by the new mode (the subdivision mode takes part in click expansion). It does
not write to disk on every call: at the high trigger rate of a slider / wheel, each full configuration
write (read, merge, write, backup = about 8 file operations) would both slow the command thread and
collide with other concurrent settings saves.

## `start_background_render`

Panic isolation: the collect/start phase (native inference libraries, cache locks, `AppState` access,
...) may panic. This function is now also called on a separate thread by `request_background_render`,
so no command thread is left as a backstop; without resetting `BG_RENDER_ACTIVE` here every later
render request would be skipped as "already active", background pre-render would be dead forever, and
the frontend progress events would never end.

Pass identifier: it goes out with progress events so the frontend can recognise "a new round may
restart". It is the pass epoch, which only increments at round end / project switch, so it is constant
throughout a round and necessarily different across rounds (see
`PlaybackRenderingStateEvent::pass`). The denominator of the project-level summary is the total number
of clips needing render: it only depends on the set of clips on the timeline that need pitch edit and
not on pitch-analysis progress, so it is constant during the whole load while "the number of clips
processed this round" grows round by round as analysis completes (6, 35, ..., 465).

The idle-request log is written for every request at `debug` level. An earlier version deduplicated by
the process-global `(completed count, not-ready count)` and printed **nothing** the second time the
same combination appeared; the last three collect lines at a crash site all hit that dedup, so the log
looked like "stopped after collect" while collect had long returned and simply nobody said so. Level
controls noise now, not silence: silence deletes the evidence together with the noise.

An idle round (nothing to do) may be exactly the moment loading completes: after the last batch of
clips was processed by the previous pass, the remaining requests (batch-wise pitch analysis
completion, playback triggers) all end up here. Without reporting here, a load whose final round
happens to be idle would never show the hint. The report limits itself to once per load, so repeated
calls are safe. An `active=false` closing event must be emitted: this path may immediately follow a
round that chained into this one without sending a completion event (follow-up round / restart / start
after cancel are all "start the next round first" exit branches). If this round happens to have nothing
to do, the render chain ends here and, without the event, the status-bar badge would stay on the last
progress event of the previous round (often "rendering 100%"). The event is idempotent (when `active`
is already false the frontend merely receives the same state again), so it causes no flicker.

`pending_rendered_keys` is **not** cleared at round start. The old implementation cleared all keys
wholesale at the start of each round, while the snapshot's `rendered_pcm` resolution depends on
"key to cache entry": after clearing any snapshot rebuild treats **already rendered** clips as unrendered,
so the playing transport is muted and frozen again; under a render restart storm (batch project load /
continuous edits) this gives a persistent "play, mute-freeze" flicker, showing as stuttering audio and a
cursor that nearly stays in place. Keys are now removed on demand at **render invalidation**
(`invalidate_clip_all_caches` / `invalidate_clip_for_pitch_edit`), with precise semantics, and they
persist across rounds, so playback continuity is no longer interrupted by render restarts.

Progress tracking: clip-level progress is advanced by the render loop (the same for all processors); the
HiFiGAN inference chunks / WORLD synthesis blocks refine within a clip through
`report_unit_progress_current` (the channel fan-out of true stereo is folded into clip-level progress,
see `renderer::progress`). The progress callback receives values that have **already passed the monotonic
gate** (`renderer::progress` is the only exit). Progress events of an old-generation render thread must
not refresh the frontend state any more, or the late old event would light up "rendering XX%" again after
the new project finished rendering.

An explicit `drop(state)` is not needed: `state` is a `State<'_, AppState>`, a borrow guard rather than an
owned value, so `drop` merely ends the borrow early, and NLL already ends it at the last use (this is what
clippy's `drop_non_drop` reports: the call did nothing). `app_clone` is a real value, and keeping its drop
expresses "release before handing it to the thread".

## `playback_priority_sec`

The current "playback focus" (seconds): the background render uses it to reorder the pending queue. While
the engine is playing it is the live transport position (the audio clock), i.e. the position the user is
**listening to / about to hear**; when not playing it is the timeline cursor (where the user last
positioned), i.e. the position the user is **most likely to play next**. So whether the user waits during
playback or parks the cursor mid-project and then triggers rendering, the clips next to that position are
rendered first. The audible position is `base + elapsed` (the same meaning as the "pause point" of
`stop_audio`): the timeline playback base is always 0, i.e. the absolute timeline position; for file
playback it equals the transport position shown in the UI. Using only `elapsed` (`position_frames`) would
lose the start offset of file playback and shift the "playback focus" of the render priority.

## `render_priority_key` / `select_next_render_index`

The key is `(is after/before the playback focus, clip start)` in ascending lexicographic order. Group 0
holds clips that **cover** the focus (being listened to) or lie after it (about to be heard), ordered
inside the group by timeline start; the clip covering the current position has the smallest start and is
therefore the first priority. Group 1 holds clips before the focus (heard already / cursor passed) and
renders last. `select_next_render_index` picks, among entries **not yet started**, the next clip to render
by the live playback position and returns `None` when none remain. It is only called at a clip boundary
(the previous render finished / hit the cache), so a render in progress is never interrupted: reordering
only influences "who is rendered next".

## `try_emit_render_cache_summary`

It reports the **project-level** render-cache reuse summary (**at most once** per project load). The frontend
uses it to show "how much this open reused and saved" in the status bar. All numbers come from the load-level
accumulated snapshot of `render_summary`, deduplicated per clip and kept across pass restarts; they are never
"how many were processed this round". The denominator is the total number of clips the project needs to
render.

Why "at most once": the message means the result of **this open**, but the "converged" condition (no clip
skipped in the round because pitch analysis was unfinished) still gets satisfied by later passes after loading
completes. The typical trigger is `invalidate_clip_for_pitch_edit`: it **deliberately keeps** the
`RenderedClipCache` entry and only releases the pending binding (so a pad can be used seamlessly until the new
render completes, see its documentation). Then a clip "with an entry in the cache but no registration" is
judged by the work gate as pending, runs a zero-cost pass and satisfies the convergence condition again. The
result was the user seeing the same "reused by this open" again every time they paused/played. So a one-shot
flag locks it: one report per project load, reset by `cancel_background_render` (the mandatory path of
opening/creating a project).

## `claim_load_summary_slot` / `schedule_settled_render_cache_summary`

`project_total == 0` (early startup / empty project / before opening a project) does **not** take the slot:
idle rounds at those moments also reach the report point, and setting the flag there would swallow the one
hint due after the load really completes. With content only one report per load passes; the slot is returned
by `reset_load_summary_slot` on project switch.

After the quiet window ends the fallback reports the project-level summary once. If another pass completes
inside the window the timing restarts (loading still advances, so a report now would be a mid-load value); if
this round already reported (the converged path reported first) it is skipped. The fallback exists for
projects where "the convergence condition never holds" (clips that can never become ready). But **the quiet
window alone cannot tell "analysis finished" from "a long gap between two analysis batches"**: analysing one
long file easily takes seconds, no pass completes in the gap, and the quiet window expires as usual. A report
then would show a mid-load value, and the slot would already be taken, so the correct hint at real completion
would be lost. Therefore it additionally requires "no pitch-analysis batch in progress"
(`get_clip_pitch_batch_progress` is `None`): it is the authoritative signal that "all results that were due
have arrived" and separates the two cases.

## `BG_RENDER_REQUEST_SEQ`

The render request sequence number increments **on every request** and goes into the log to distinguish "the
same message printed repeatedly" from "two requests really arrived". At a crash site two
`[bg_render] idle` lines between the last three `[collect_clips_needing_render]` lines had **disappeared
completely**: the dedup key was the process-global `(completed count << 32) | not-ready count`, and the second
time the same combination appeared nothing was printed. So "the log stops after collect" looked like "stuck
inside collect" while collect had long returned. **Diagnostics that lie cost more than no diagnostics.**

## `StageTimer`

Paired stage-timing log lines: `[stage] begin=X` / `[stage] end=X elapsed_ms=N`. Why `Drop` rather than writing
begin/end by hand twice: the heavy stages have many early returns (cancel, nothing to do, error branches); a
hand-written `end` inevitably misses some of them, and **the missed one is precisely the exceptional path**,
the one needed most when something goes wrong. `Drop` runs on return, `?` and panic unwinding. It logs at
`debug` level: no spam at the default level while the diagnostic level (the high level used at the crash site)
sees complete pairs, which answers "which stage did the main thread enter last, and did it come out".

## `SLOW_CLIP_WARN_THRESHOLD` / `SNAPSHOT_REFRESH_MIN_MS`

`SLOW_CLIP_WARN_THRESHOLD`: normal synthesis takes hundreds of milliseconds; exceeding the threshold is a direct
clue that the user will feel a stall or that progress is stuck, and it is also the only per-clip signal still
worth bothering the user with after per-clip trace logs were demoted to a debug switch.

`SNAPSHOT_REFRESH_MIN_MS`: every refresh makes the worker rebuild the full snapshot (O(clips)) and swap in the new
one (triggering one 20 ms crossfade). Pushing per clip means a rebuild every few tens of milliseconds in long
projects, needlessly subjecting the realtime thread to a series of snapshot generations. A waiting transport only
needs "eventually ready", so it is throttled; one unconditional refresh at round end guarantees the last publish
is not lost.

## `render_background_pass`

The pass does **not** walk clips in a fixed order: at every clip boundary the next clip is chosen by the live
playback position (see `select_next_render_index`) so clips at the cursor position and after it render first; a
clip already rendering is never interrupted, reordering only affects entries not yet started.

- Persist admission counters: a baseline is taken at round start and the delta at round end shows how many
  products passed admission, how many were rejected and why. Background rendering restarts repeatedly and using
  the global totals as per-round results would contaminate them.
- Progress events are sent to the frontend only once real synthesis starts. If the whole round hits the cache,
  there is no need to show render progress, avoiding a progress bar that flashes on the first playback after
  opening a project.
- Per-clip begin/done are **trace-level** logs: a round of 465 clips would be 930 lines, while the information
  they carry (who was processed, how long it took) is already covered by the round summary line
  (`[bg_render] complete:`) and `[bg_render][cache] DONE`. They are silent by default and only printed under the
  "high" log verbosity; what really deserves to disturb the user is only "a clip stuck for a long time", judged
  separately.
- Restart quiet window: a request pending longer than the window is escalated to a real cancel. During an
  invalidation storm (project load / continuous editing) the timestamp is refreshed continuously and the current
  round is not interrupted; one edit delays the restart by at most one window. It goes through
  `request_global_cancel` rather than a direct store because the epoch must advance (see the lifecycle contract
  of `BG_RENDER_CANCEL`).
- Disk read-back: on a memory miss it falls back to the disk; a hit refills the memory cache, registers the pending
  key and skips synthesis for this clip. Disk I/O is only allowed here (render thread); the audio callback and
  `build_snapshot` never read the disk.
- Miss attribution: if excluding some input instead hits the disk, that input drifted between the two sessions;
  this is the only way to locate a "whole-library silent invalidation".
- The progress bar is lit on the first miss (all hits never flash it). By then some clips may already have hit the
  cache, so the real overall progress is reported instead of a hard-coded 0. The progress value passes the
  monotonic gate; if the gate returns `None` (nothing new this round) it falls back to the raw value, because this
  "light the badge" event must be sent and cannot be eaten by the gate. At the clip boundary the same gate is
  applied: the last clip's in-unit reports often already reached 100%, so after `advance_clip` the value equals the
  previous event, the gate returns `None` and sending is skipped (progress did not advance, another IPC would be
  pointless).
- Persistence: the render product is written to disk asynchronously (not blocking the render thread); the master
  switch, minimum clip duration, per-entry cap and reserved disk space are filtered inside `store_*`.
- Tension no longer has a separate cache variant: it was moved into a vocoder-internal mel-domain operation
  (`audio/rd_tension.rs`) and is produced together with `RenderedClipCache`, so no extra render pass is needed here.
- By default only "unusually slow" clips are logged; in addition the real render time is recorded (without any extra
  measurement): the diagnostics bundle's `render_stats` computes percentiles from it. A synthetic benchmark cannot
  answer "is rendering slow on this machine"; this can.
- After each clip (cache hit or newly rendered) an engine snapshot refresh is pushed. It is the only entry that ends
  the "wait in place for render" state (see `AudioEngine::refresh_rendered_snapshot`): the producer publishes
  actively, with no polling / version comparison / wait-state reporting, and the waiting transport re-decides
  readiness on the next audio block and continues playing. The refresh is throttled to `SNAPSHOT_REFRESH_MIN_MS`
  and one unconditional refresh at round end guarantees the last clip's result is published.
- Common round-end wrap-up: the next two steps (persist-admission delta and pass-epoch advance) must run for both
  "completed normally" and "canceled", so they sit before the branches. A canceled round also produces admission
  results (already handed over in immediate mode) and missing them would underestimate. The pass epoch is advanced
  because the fallback reporting thread uses it to tell "whether another round ended while waiting"; canceled
  rounds count as progress too (they also settled a batch of clips), and missing them would make the fallback
  window judge "load converged" wrongly during an edit storm of consecutive cancels and report a mid-load value to
  the user first.
- Cancel without restart (for example a round cut off after a timeline version change with no edit requesting a new
  round) ends the render chain here and must emit a completion event, otherwise the status-bar badge stays on the
  last progress event ("rendering 100%") and never disappears. When `start_background_render` is stopped by an
  external cancel path, that path (`cancel_background_render`) carries its own completion event.
- Render done: the cache is filled, and the next `play_original` `update_timeline` reads the clips in the cache
  through `build_snapshot`. `engine.update_timeline` is deliberately not called here, to avoid triggering the
  auto-trigger in `handle_update_timeline` and forming a feedback loop.
- Persist admission is a kind of **silent failure**: the product enters the in-memory cache and playback is
  completely normal, but nothing is ever persisted, so every reopen of the project re-synthesizes. It is only
  logged when there are real rejections, with a per-reason breakdown, so a "low hit rate" can be traced to the
  gate that blocks.
- Follow-up round: the first round may skip some clips because pitch analysis was unfinished, and no new "cache
  invalidated" event follows the analysis completion, so a round is run proactively so that all clips needing
  render really enter the cache once the user has waited for the background render progress to end. It must be
  bound to "this round made real progress" (see `should_follow_up_render`), otherwise it forms an endless 100% CPU
  background render loop that makes the whole app unresponsive. The trigger conditions match `handle_update_timeline`
  / `handle_clip_pitch_ready`: pre-render enabled means follow up; disabled, only when the transport is playing,
  because play-triggered on-demand rendering likewise depends on the skipped clips' results to end the in-place
  wait, and the follow-up covers the window where "pitch analysis completes in the middle of this round" (no new
  `ClipPitchReady` event brings the request back afterwards).
- Cache reuse summary: two hard constraints, missing either one reproduces the old "per-round numbers" problem.
  (1) The values are **project-level** (`render_summary` accumulates deduplicated per clip and the denominator is
  the total clips the project needs to render), not how many this round processed. (2) **Report once, after load
  convergence.** Opening a project loads step by step: pitch analysis completes in batches, unlocks renderable
  clips in batches and runs a dozen or so passes (6 / 35 / 137 / ... / 465 measured). Per-round reports would show
  the user a series of contradictory mid-load values such as `6/6`, `5/35`, `156/465`. The position matters too: it
  must come after all the "another round needed" early-return branches above (those mean loading has not
  finished, and a report now would be a mid-load value). The convergence criterion is that no clip was skipped in
  this round because pitch analysis was unfinished (`skipped_not_ready == 0`), i.e. this round already covered
  all renderable clips of the project. For clips that can "never become ready" (missing source file, ...) the
  condition never holds, hence the extra quiet-window fallback (see `schedule_settled_render_cache_summary`). The
  report itself is rate limited by `try_emit_render_cache_summary` to once per load.

## `ensure_render_pass_running` / `schedule_render_pass` / `request_background_render`

`ensure_render_pass_running`: on-demand render for playback commands: **regardless of the background pre-render
switch**, ensure a round is running (this playback needs the results of pending clips). The switch only decides
"whether edits trigger rendering automatically"; play-triggered rendering is a necessary condition of the
transport's "wait in place + auto-play when ready" contract. A pass that is already running needs no action: its
pending list already covers all pending clips, and later cache invalidations trigger a coalesced restart through
`handle_update_timeline`.

`schedule_render_pass`: requests a render round and coalesces duplicate requests within the debounce window into
one start. Why the scheduler flag is cleared **before calling `start_background_render`**: if cleared after the
start completes, a new request arriving during the wait window would be coalesced because a "scheduler thread
already exists", while `BG_RENDER_ACTIVE` is still false at that moment: it neither enters the restart-coalescing
branch nor the new-start branch, and the request is really lost. Clearing early guarantees a new request always
opens a new schedule; the concurrent race with an in-flight scheduler thread is settled by the
`BG_RENDER_ACTIVE` guard of `start_background_render` itself, and the loser re-sends a restart request so the
in-flight pass converges to the newer timeline (the in-flight pass covers the pending set collected at its own
time, which may lag behind the timeline seen by this request). The wait loops instead of a single sleep until "a
full window of silence after the last request": a new request arriving in the window refreshes the timestamp and
the remaining wait must be recomputed.

`request_background_render`: requests one background pre-render round (edit-triggered; subject to the
"background pre-render" switch). Thread-safety convention (deadlock avoidance): `start_background_render` locks
`state.timeline` internally, while this function is often used by callers that **already hold the timeline lock**
(for example the scale-change branch of `set_timeline_tempo_map`). A std `Mutex` is not reentrant, so starting the
render synchronously on the caller's thread would self-deadlock the caller: the command thread blocks forever and
the whole app becomes unresponsive. So this function only does atomic state checks and marking (lock-free) and
leaves the real start to the scheduler thread, which collects the pending set after the timeline lock is
naturally released. Division of labour with `start_background_render`: the latter is "start a round now", this
one "start a round after the debounce window ends" and coalesces into a restart request when a pass is already
running. The return value is for diagnostics only and callers generally ignore it. When background pre-render is
disabled this is the last line of defence for clearing the global cancel flag: `cancel_background_render`, which
sets it, is always called on opening/creating a project, and if it is not reset here the flag stays true (see the
flag's lifecycle comment). The in-flight render is not cancelled at once (an invalidation storm would interrupt it
again and again so each round advances only two or three clips); only a coalesced restart request is recorded and
the render loop decides at a clip boundary by the quiet window whether to escalate to a cancel.

## `cancel_background_render`

Called **unconditionally** by `new_project` / `open_project` (the frontend thunks call it once each too), so "no
background render was running at that moment" is the norm and not an anomaly; the global cancel flag must be
handled separately by `was_active`. With a render running, the loop exits at the next clip boundary instead of
finishing rendering the old project, going through `request_global_cancel` to advance the epoch at the same time
(see `render_cancel.rs`). **With no background render running, a cancel signal must never be left behind:**
`BG_RENDER_CANCEL` is only cleared on the start (beginning of `start_background_render`) and wrap-up paths of
"background pre-render", whereas `request_background_render` returns through the disabled branch without clearing
the flag when background pre-render is disabled. So "opening a project (which always calls this function) with
background pre-render off" would leave the flag true forever, after which every foreground `play_original`
pre-render would be aborted at its first checkpoint after decoding, showing as "long audio does not render and
playback falls back to the original". Therefore the flag must be reset actively here instead of simply not being
set.

The project-level reuse summary is also reset to zero: this function is the mandatory path of opening/creating a
project, i.e. the boundary of "one load"; without zeroing, the new project would show the previous project's reuse
rate. The pass epoch is advanced as well: the fallback reporting thread left over from the previous project is
still sleeping, and it would treat this project switch as "another round ended" and keep waiting instead of
waking up and reporting the new project's mid-load value. The request counter restarts at 0 for the new project
(the `request=` in the log is only comparable within one load), and the new project must be able to report "reuse
of this open" once again. The frontend is told at once that background rendering ended, so a late progress event
of the old thread cannot leave the state at "rendering 100%"; if a new round of the new project follows, it sends
`active=true` again.
