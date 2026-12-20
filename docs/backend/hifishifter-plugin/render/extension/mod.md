# mod.rs

Source: `backend/hifishifter-plugin/src/render/extension/mod.rs`

Per-entry extension ownership (`ExtensionOwner`). Strong references are kept by the entry builder
and do not dangle on component destruction.

## Why a module directory

This module used to be one 8,597-line file: output arbitration, gating, stream geometry, capture
output, host binding, persisted state and the diagnostic ring all in one place, so any change meant
paging through thousands of lines. It is now split by responsibility into sibling submodules;
`ExtensionOwner` and its constants stay here.

* The move was verbatim: apart from per-item visibility and per-file headers, no line was rewritten,
  and each `impl ExtensionOwner` block was cut from the original one by method group, keeping the
  order inside a group.
* Visibility is `pub(super)` because the items used to be private to this module, i.e. visible to
  `render::extension` and its descendants. `pub(super)` inside a submodule means the same set, so
  reachability did not change and `dead_code` / `private_interfaces` report the same items as before.
  One method that was already `pub(super)` (= `pub(in crate::render)`) was rewritten with an explicit
  path, because `pub(super)` in a submodule would narrow by one level.
* Submodules see each other through `use super::*`, which gives them this module's private names
  (`use` bindings, `pub(super)` types and constants), since a submodule can see its ancestors'
  private items. Moved code keeps the pre-split `super::document` spelling (`super` was `render`),
  maintained by the `use super::{document, ...}` line.

## Field notes

* `retired`: the host may still hold the previous document's `ARAPlugInExtensionInstance*` and send
  the last `removePlaybackRegion` calls after the next bind callback, so freeing immediately is a
  use-after-free. They are kept until the owner is destroyed; the cost is one extra entry per
  document a processor ever bound, a tiny bound.
* `host_self_report`: VST3 host identity comes from `IHostApplication` (the native adapter and a
  process-level probe each hold one); CLAP has no such interface but `clap_host_t` carries the host's
  self-reported name and version. Both are diagnostic facts only, so they share one read-only slot
  with a single reader path, and nothing branches on the host name.
* `bound_once`: `document == None` can mean either "the host never bound" (Cubase was observed never
  querying the ARA entry point) or "bound, then the document was destroyed". They used to share one
  "document closed" message and the frontend told users to close and reopen the plug-in window, which
  never helps in the first case. A monotonic flag separates them; it does not fall back because a
  bound-then-closed instance really is closed, and `document_closed()` deliberately does not clear it.
* `assignment_revision`: instance-level because "should this render input be recomputed" is an
  instance question. REAPER creates one instance per playback region of an ARA document, and the
  document-level `scope_revision` would tie 52 unrelated instances together: any instance's assignment
  churn (the host re-sends many times in one edit) would mismatch the others' `PreparedVersion` and
  each would re-run a whole synthesis on byte-identical input. It is also the authorization criterion
  for `host_query_authorized`: comparing the document-level counter let another instance's assignment
  change revoke this instance's enumeration in progress, so every `read_take` failed and the inventory
  was cleared to an empty table, then a panic (see the empty-table guard of `ui_inventory`).
* `binding_mode`: read per block by `audio_process_inner` on the audio thread, which cannot lock;
  writers are the ARA bind success and the bind window closing, about once per session. Both values
  are facts about the past ("the host bound us" / "the host did not bind within the grace period") and
  do not become false later, so the value is monotonic. The only exception is a host violating the ARA
  contract by binding after `setActive`, where the write overwrites to `Ara`, which should win (and
  `signal_source` checks the live binding first).
* `playback_covered`: `is_editor_only()` must be evaluated lock-free on the audio thread, so the
  document-level fact "another instance holds playback" is computed by the document on every
  bind/assignment change and pushed here. It resolves the Cubase "edits do not change the sound"
  case: Cubase 15 gives the plug-in a single instance with roles `[editor, view]` (log:
  `playback ownership: 1 live renderer instance(s) but NONE holds the playback role`), so `process`
  always used `pass_through` and the user heard host audio forever. With the reading, REAPER (editor
  + playback instances) keeps passing through (the existing `vst3/audio_boundary_tests` contract)
  and Cubase's single instance takes over rendering.
* `host`: the field is `HostBackend`, not the concrete `Arc<NativeHost>`, so the generic layer does
  not depend on REAPER types and every call site that needs the native extension must call `reaper()`
  and handle `None`, making the dependency visible and capability-gated.
* `host_bypass`: a failed read (timeout, FX not found) is not a verdict. Writing `Unknown` would make
  "the user already bypassed" vanish and the render gate reopen ("bypassed but still rendering"), so
  the last verdict is kept and expiry is decided by the timestamp. Unknown must equal the old
  behaviour (render as usual): defaulting to "bypassed" would silence every host that cannot supply the
  reading (Cubase / Studio One / any non-REAPER host). The flip invalidates the render input at the
  same place so both directions cannot drift: when bypass is lifted the host fetches audio at once and
  a snapshot still from the bypassed period would be heard first. The verdict timestamp exists because
  "was read" and "still valid" differ: after the host changes track, project or unloads the FX the old
  reading must abstain. The sample attempt is throttled separately because enumeration backs off to
  4 s on structural failures while a user bypass must be seen within a UI tick. The test-only age
  offset exists because the timestamp counts milliseconds since process start and cannot precede it,
  so "aging by 60 s" in a freshly started test process would saturate to "just sampled".
* `setup_sample_rate`: `process` once selected the snapshot by `ProcessContext::sample_rate` and only
  accepted 44.1/48k, returning `kResultFalse` otherwise, while `setupProcessing` accepts 44.1..192k.
  With a 96k host (or one reporting different rates in the two places) the audio thread returned
  error codes continuously: silence or removal from the chain. Snapshots are now chosen by the
  authoritative `setupProcessing` rate.
* `bus_arrangement`: `setBusArrangements` accepted mono but `getBusArrangement` always replied
  `kStereo`, lying to the host, which then renegotiated or laid out buffers with the wrong channel
  count (flip-flopping arrangements or silence on mono tracks, very common for vocals).
* `published_once` vs `prepared`: `prepared` answers "which input version is this snapshot", advanced
  only by a successful publish; the boolean answers "does it still exist", cleared by
  `revoke_snapshots` / stopping the editor / rebinding. In one field "input temporarily revoked" and
  "content changed" could not be told apart although they need opposite handling (recompute vs just
  re-read the snapshot). It is not derived from `snapshot.is_ready()`, which `clear()` (real input
  loss) and "this instance never renders again" both rewrite; `is_ready()` remains a precondition for
  publishing but cannot alone mean "this version was already computed" (see the version gate of
  `prepare_job`).
* `save_before_ready`: on FX creation the host calls `getState` before `setActive`, so every normal
  load hits "graph not ready" once; as a WARN, 81 normal-path lines in the field drowned real WARNs.
  A streak still deserves a WARN: the host never handed us the graph (or we never converged) and each
  user save would get the previous snapshot.
* `defer_streak`: a single `deferred` line and "permanently stalled" look the same in the log;
  only a monotonically growing streak with no later `published` is stall evidence, while a count that
  returns to 0 means each round was re-queued and really ran ("slow", not "dead"). Per instance
  because version, assignment and snapshot are all instance facts.
* `refreshed_generation`: two atomics rather than a boolean, since a boolean only says "dirty" while
  "which generation I refreshed to" is correct when another generation arrives during a refresh (the
  same rule as `presentation_revision`).
* `raw_tape`: the processed result needs neural synthesis (seconds), but "hear something right after
  recording" is the minimum user expectation. With the raw PCM the output fallback is
  processed -> raw -> passthrough outside range, so silence only means "no material". It is separate
  from `snapshots` because the update cadence differs and this one stays valid while synthesis fails
  or has not finished.
* `output_token` / `declick` / `layered_probe`: per stream because prefetch and realtime blocks
  alternate; sharing one would let a prefetch block rewrite what the realtime stream sees as the
  "previous source" and fade at a non-switch (or miss a real switch).
* `click` ledger: the five possible click mechanisms (false silence, empty fallback, linear
  crossfade, first block output as-is, position jump) are told apart only by several readings on the
  same block; a counter of "how many times" can never answer "which kind this time". `click_readout`
  must outlive timer ticks: a 30 s render has more than 200 readings, and only merging them by
  (category x attribution) into one window gives a few lines instead of hundreds.
* `capture_ready_revision`: an explicit reading rather than unpacking bits of `capture_prepared`
  (`revision ^ (edit << 32)`), which would break once the generation grows past 32 bits.
* `pending_reported_revision`: warn once per material generation; it is a state, not an event, and a
  line per 100 ms heartbeat would fill the log.
* `streams`: the SDK allows `kRealtime` and `kPrefetch` to alternate on one instance
  (`ivstaudioprocessor.h:138-143`). A shared `last_block_start` makes prefetch's position movement turn
  a repeated realtime block into an "advance", so the gate replays one short segment (users heard "the
  first 0.7 s repeating"); capture's `expected_next` would be split by two streams into one segment
  per block.
* `rt_last_read_frames`: the expected continuation is "previous block start + its frames", otherwise
  every normal advance counts as a jump (the cause of "every block passes through").
* `rt_last_read_pass`: across passes the difference is huge (a start or rewind) but it is not a
  read-cursor jump: a pass boundary restarts anyway, and the previous output tail belongs to another
  position, so crossfading it would overlay two unrelated signals and create a click.
* `gate_cleared_rolling`: `gate_cleared` rises every block while stopped (correct: stop should fade
  out), so it can neither enter the readout criteria nor serve as defect evidence. "Position moving but
  the whole block written as zeros" is a structural error: a block that would really be played was
  dropped. When the position criterion (`emit_allowed`) holds the gate must be open, so this should
  stay 0; non-zero means another path "records bookkeeping and makes silence".
* `prepare_inflight`: not `worker.state().0`, which is the mailbox busy flag and counts any queued
  work (offline one-shot preparation, a test fixture's manual job, the previous round's cleanup). As a
  merge gate it would silently drop a real dirtying while somebody else uses the mailbox, and that
  occupant would not recompute for us afterwards. Only the instance's own jobs count.
* `render_dirty`: "document-level changes only notify, never wait" is the core discipline; this bit is
  its observable consequence: true means someone will recompute this round, constantly false means
  nothing needs recomputing (the version gate says "up to date").
* `offline_first_block_waited`: the offline render thread is one to two orders of magnitude faster than
  realtime while offline preparation is asynchronous (`setup_processing` only schedules and does not
  wait, see `prepare_offline_now`), so the first offline block often landed before the snapshot was
  published and was written as zeros, making the whole export silent (report: "export has no sound,
  reopening the project fixes it"). The offline thread is not a realtime thread, so waiting a few
  seconds once is the correct cost; no further waiting after that so a never-converging session cannot
  hang the export.
* `retry_at_ms`: a gate for re-queueing after a version is superseded. An import fires several region
  creates/updates in a row, each advancing `document.revision`; without a gate `prepare_job` spins on
  "published -> version changed -> re-queue -> changed again" (field 22:58:08-11: 6 mixdowns and
  22:58:56: 3, with not one `[ara] prepared` line). It holds a time rather than a count because a count
  cannot answer "should I try again now" and the 20 ms document tick asks that every beat.
* `bound_snapshot_fallback`: equals how often "our sound was due but host audio replaced it". Should
  stay 0 after T9/T10; a rise means snapshot clearing / synthesis dropping is back.
* `rung_locked`: the old implementation re-arbitrated every block, so `Raw -> Processed` could happen
  in the middle of music. A source switch is a click, and it landed exactly when "just recorded and
  background synthesis just finished", i.e. 0.4-0.7 s after the user started playback. Latching gives
  one content source per playback; a switch can only happen at a pass boundary, which restarts anyway.
* `position_corrections` / `max_correction_frames` (T3): the output side reads the snapshot by block-start `position` while
  the capture side keeps its own bookkeeping (`expected_next`). A difference of a few to dozens of
  frames makes the read cursor jump once: backward replays heard content, forward skips content.
  Recording it is what answers "how many frames did it jump" on the next reproduction.
* Hole readout `tape_holes` / `tape_hole_frames` (T-S1-6): the direct cause of "a click 0.4-0.7 s after start" was a hole at the head of
  the material that we did not record, which the processed result once treated as "recorded silence".
  Printing hole count and total frames removes the need to judge by ear, and `holes=0` is the criterion
  for "the hole hypothesis does not hold, look elsewhere".
* `clock_rewinds_seen`: a rewind is an event, not a reading. Readings go out every 100 ms while an
  event should appear once, on the beat when the count really grows; without this baseline
  `rewinds > 0` would re-report the same event every beat until the session ends.
* `last_ctx_diag`: the fingerprint has no position (see `BlockTraceRing::last_context`) but position
  is the column users actually want, so a line is added every `CONTEXT_SUMMARY_MS` even when the shape
  is unchanged.
* `buffer_audit_scrubbed`: only an atomic, no log. A missed write happens when the audio thread most
  needs to save time (often the dropout the missed write itself caused), and taking the log lock or
  doing file I/O then only amplifies the failure; `log_buffer_audit` carries it on its periodic line.
* `gate_resting_run`: per-block judging would turn a single Resting block (one scheduling jitter, one
  host reuse of the same range) into an `apply_gate_fade_out`: 64 frames down to zero and back on the
  next block (about 1.3 ms of dropout), heard as random clicks during playback. A real stop satisfies
  the criterion continuously, so two consecutive blocks are the boundary; the cost is about one block
  (10 ms) more sound after a stop.
* `render_wanted`: synthesis takes seconds and needs locks / allocation, so the audio thread
  never schedules it; it writes one atomic and the session actor's render task does the scheduling (it
  already has in-flight checks, cancellation and retry budget, much safer than a second synthesis path
  from the audio thread).
* `offline_prepare_worker`: after offline preparation changed from "wait synchronously in the host
  callback" to "schedule once + finish in the background", hosts call `setupProcessing` and
  `setProcessing(true)` in quick succession; one thread per call could mean dozens of threads racing
  for the same synthesis, so only one is allowed.
* `restore_applied_digest` (T-D5) and `last_ara_state`: the host hands the same save back repeatedly (editor
  reopen, redo after undo, document rebuild); re-reconciling an already merged payload is wasted work
  and relights the banner on failure, so same digest and no unmerged payload counts as merged. The last
  encoded `EditState` is kept because the host may call `getState` after the document closed
  (`bound_once == true && document == None`); it used to fall into the Capture branch and serialize an
  empty `EditState` never written by ARA, overwriting the user's ARA edits.
* `preparation` (background queue): not a `OnceLock`: `stop_editor()` closes it (`mailbox.closed` is
  permanently true and the worker joined), and `OnceLock::get_or_init` after a rebind would return the
  same dead queue. A rebound instance could receive regions and bind but never queue a snapshot
  (`request()` always returned `"host preparation closed"`): empty timeline and silent playback after
  reopening the project. The queue must be replaceable.
* `host_folder_depth`: an instance fact (which track this FX sits on) while the other inputs of the host
  audio reading are document-level. Enumeration reads it each round and caching it spares the per-tick
  publish path a host call. `None` is not "not a folder parent": it only makes classification fall back
  to "still waiting" instead of an arrow pointing the wrong way.
* `last_pass_report`: that readout was a `log::debug!` on the audio thread (one line per pass, 328 lines in
  the field); on the host tick it is summarized every 30 s, so a 10-minute session has 20 lines while
  "how many passes and why the last one" is still answerable.
* `last_enumeration`: the UI timer is 20 ms (50 Hz). The playhead must keep up (`host.sample` is cheap)
  but geometry/inventory enumeration costs several host calls per tick even with generation caches
  (`GetProjectStateChangeCount` ...), which at 50 Hz accumulate to noticeable UI-thread use and contend
  with the actor/render thread for the same document transaction. So the clock stays at 20 ms while
  enumeration drops to `HOST_ENUMERATION_INTERVAL`; a real host change is caught at the next throttle
  point (<= 100 ms), imperceptible.
* `last_view_tick`: when the host puts the plug-in in the background the 20 ms view timer is suspended or
  throttled, and the first tick after returning shows a gap far above 20 ms. That gap is local evidence
  of "just returned to the foreground", independent of whether the host re-sends `setActive` and of
  whether the child window receives `WM_ACTIVATEAPP` (this editor window is `WS_CHILD` and does not).
* `view_attached`: document-level heartbeats (transport sampling, inventory enumeration, model settle)
  need exactly one driver per document. Two criteria exist: role (`is_non_playback`), right in REAPER
  but wrong in Cubase 15 where a single instance has roles `[editor, view]` and "non-playback" and
  "playback" are the same object; and view (this field), which in both shapes means "the host really
  built an `IPlugView` for it". The leader prefers the instance with a view and uses the role only as
  a fallback.
* `enumeration_backoff`: the 100 ms `HOST_ENUMERATION_INTERVAL` is tuned for "the host just changed
  geometry"; on a retry that never succeeds it fully enumerates the host project (folder tree + item x
  take of every descendant track) every 110 ms, about 22,000 times in 35 minutes, of which log spam is
  only the visible part. `last_failed_revision` lets backoff not cost responsiveness: when the
  generation changes, the tier resets to full speed (a dragged item must show at once, not after 4 s).
* `capture_session`: on the owner, not the document, because the document is the ARA container and a
  Capture instance never has one. It is the same type as the ARA session (timeline, history,
  parameters, analysis and command dispatch are shared), differing only in `SessionBacking`. The
  Capture edits restored from component state wait on the owner because `IComponent::setState` can
  arrive before the editor was ever opened, while `getState` must not create a session (it would start
  an actor and file I/O); the session replays the bytes when it is created.
* `set_active_at`: ARA allows `bindToDocumentControllerWithRoles` only before `setActive`; once the host
  activates the component it never offers a binding again, so no binding after that moment confirms the
  host treats this plug-in as a plain insert, i.e. Capture mode (see `InstanceMode`). Previously that
  could only be inferred by comparing the logs of two sessions.
* `capture` store: one per instance, since two instances on one document (one recording, one playing)
  would overwrite each other's takes in a shared store.
* `event_origin_samples` / confidence: kept across transport sessions and lock-free on the audio
  thread, persisted in the component state. Copy/paste of Event FX brings the previous event's origin,
  and the old write-once implementation let one wrong 0 win forever; component state and confirmed
  domain switches overwrite with 2.
* `pass_sequence` / transport generation: `Capture::begin_transport_pass` compares epoch values only,
  and two counters starting at 1 would collide so a new pass is taken as the same and skips sealing /
  clearing pending. The transport generation is not the capture epoch because within one capture
  session stop-and-replay leaves the capture epoch unchanged, while output arbitration must recognize
  "this block belongs to the previous pass".
* `capture_prepared`: `prepare()` is driven by the UI timer every 20 ms and one synthesis takes
  seconds; without this gate one recording would be queued repeatedly, hogging the CPU outside the audio
  thread: the UI gets sluggish while the sound does not change at all.

## Constants

* Accepted sample-rate domain (`render::source` read domain): snapshots render at 44.1/48k and other
  rates are linearly resampled by `PlaybackSnapshot::copy_block`. Below 44.1k is downsampling without
  anti-aliasing (images), above 48k is upsampling; both are audible and diagnosable, while rejecting
  makes most hosts kick the plug-in out of the chain ("the plug-in disappeared"). It must be one
  constant: VST3 once hard-coded 8000.0..=384000.0 and CLAP checked nothing, so the same 4 kHz project
  was rejected by VST3 and accepted by CLAP.
* Bind grace after `setActive(true)`: some hosts bind within milliseconds around `setActive`, and
  reporting "no binding" at once would be a false alarm; 5 s covers every measured host and a real
  problem does not make the user impatient.
* `FACTS_REFRESH_INTERVAL` (1 s): `ui_inventory_stamp` early-returns mainly on
  `GetProjectStateChangeCount`. Direction (reverse) and channel mode are take/item-level properties the
  host may not reflect in the project change count; token-only early return would skip even sampling for
  "reverse take", so `render_facts` would not update, the render input would not invalidate, and the
  waveform would change while the sound does not. After this interval a round is force-resampled so any
  take-level change penetrates the early return. A real host change still goes by the token (<= 100 ms);
  this only covers "token did not move", pins the worst-case latency to 1 s and idle full enumeration to
  1 Hz (negligible vs the 50 Hz timer, yet enough for a reverse to take effect right after the user lets go).
* `Connecting` bound: "attaching k/n" in the load window heals by itself so the UI does not bother the
  user, but if the instance count stalls halfway (the host cancelled later creations, or one region's
  instance failed) it becomes a permanent lie, a progress bar stuck at 7/52. 30 s is nearly eight times
  the full load of the reference project (3.8 s), so a normal load cannot hit it.
* Stale sample grace: `resume_resync` hangs only on `IComponent::setActive(true)`, which hosts do not
  call on a mere focus change. After the timer is throttled or stopped in the background, the first
  round back in the foreground would still hit "token unchanged + sampled within 1 s" and `ui_tracks` /
  `region_items` would stay at the pre-pause snapshot, so users saw Clips go back to "waiting for the
  host to finish audio allocation". Same order as `FACTS_REFRESH_INTERVAL`: a normal path resamples
  every 1 s, so exceeding it means the timer really missed runs.
* Timer stall gap (500 ms): the normal period is 20 ms and 25 periods separate a scheduling jitter from
  process suspension / throttling, yet is short enough to trigger a resync on the first frame after
  returning. Unlike the stale-sample grace (stale data), this means the event source itself stopped,
  which only the first tick after recovery can notice.
* `OFFLINE_PREPARE_TIMEOUT` (15 s): the call waits synchronously on the host's prepare/UI thread while
  offline rendering (freeze / glue / export) bakes whatever is audible at that moment into the product;
  waiting too little produces silence in the product, a data-correctness failure much worse than a UI
  stall, so it prefers to wait. It is an upper bound only: normally an edit already started background
  preparation and only the remaining inference time is waited. Not longer: 180 s would freeze the host
  UI for three minutes. Truly removing the synchronous wait needs async completion plus progress
  reporting (a separate item); until then non-convergence exits early through the attempt cap of
  `prepare_offline_until`.
* `PREPARE_RETRY_BACKOFF_MS`: first step 8 ms because jitter inside one host edit transaction (inventory
  arriving late, model not settled) usually vanishes within one audio block (512 frames at 48 kHz =
  10.7 ms); waiting longer opens a perceptible gap between "curve drawn" and "sound", not waiting
  re-queues dozens of times in the same millisecond. Each step x4, capped at 2 s: a persistent failure
  (source never readable, model never converges) is held to once per 2 s, an acceptable background cost
  where spinning is not. There is deliberately no attempt cap: a cap is silent abandonment under another
  name. The first defect fixed was "after a skip it never comes again" (`Ok(())` cleared the dirty bit so
  the re-queue blocked itself); capping the retries would move the same defect to after the 6th time.
  Persistent failures are exposed by `[render] deferred reason=... streak=N`, not "handled" by stopping.
* `now_ms` (process-level monotonic): `Instant` cannot be stored in an atomic, and the retry expiry
  test is read once per instance on the 20 ms tick: a lock would turn an atomic read into cross-thread
  contention.
* Reason ledger (WP-1): the existing readouts of `service_render_retries` and `defer_round` are rate
  limited by `(reason, bucket)` and show only "changed or not", never "how many in total"; this
  accumulates deferred / retry per reason and prints one total every 5 s, which can answer "is the 1885
  repeat-suppressed lines a spin". It flushes on the existing 20 ms tick rather than a background thread.
* `PrepareOutcome`: the old signature was `Result<(), String>` and the scheduler read `Ok` as "this
  version is done" and cleared the dirty bit; but seven branches of `prepare_job` returned `Ok` meaning
  "this round did not run": model not settled, version in flight, repeat gate, no renderable clip,
  cancelled, empty assignment, version superseded. Merging them with "published" made every skip cancel
  the only retry: the dirty bit cleared, the first line of the re-queue `if !render_dirty { return }`
  returned, and nobody computed again (users: "curve drawn, sometimes no sound at all"). `Published`
  may clear the dirty bit (really done); `Deferred` keeps it and re-queues by the backoff table (work not
  finished); `Superseded` keeps it and re-queues (finished, but the product is void).
* `RenderDirtyReason`: `prepare()` used to be an "enqueue this work" action, so every place that noticed
  a change walked all instances to call it, an O(N^2) cost in a 52-instance project. Now a document-level
  change only notifies (`DocumentSession::notify_render_input_changed`) and each instance decides whether
  to compute. The reason must therefore travel with the notification: diagnostics have to answer "who
  woke this round" and rate-limited logs need to split by key. The `Retry` reason is single on purpose:
  the old enum had `Requeue` ("dirtied meanwhile") used only by a re-queue path that no longer exists, and
  two names side by side would blur "new edit" and "still waiting for the model" in the
  `[render] deferred` histogram, which need to be investigated in opposite directions. Reverse mapping
  (`name_of_code`): diagnostic lines once printed a bare number (`dirty_reason=1`) and readers had to look
  up the source to learn it was `assignment`, yet this readout is the only clue to "who bumps the version
  every tick"; making it require the source is the same as not having it.
* `FirstSnapshotGate`: the old gate was a one-shot `swap(true)`, put back on failure (material not
  arrived, the background computation failed), so every 20 ms view tick grabbed again, failed again and
  wrote another WARN (field: 4,134 "did not finish within 250 ms" lines in 7 s). With backoff the same
  failure leaves one line (the rate-limit key adds another layer) and success resets at once. The minimum
  interval is not 0 because `has_pending_render_sources()` takes three tables and has no reason to run on
  every 20 ms tick; 250 ms is the order of the host pre-render window (REAPER measured ~225 ms), so it
  still wins before the first block without asking every beat. `HFS_FIRST_SNAPSHOT_MS` kept its name but
  changed meaning (old: wait this long on the host thread; new: at least this long between grabs); it no
  longer affects any wait since no wait remains on that thread.

## Tests

* The reason-code table and the name table are two hand-written `match` tables and the diagnostic line
  now prints the name; updating only one shows as `none`, which looks neither like an error nor like a
  missing field and is skipped as "not dirty" during triage.
* Invariant I-9 (no silent abandonment): the seven `prepare_job` branches used to return `Ok(())`, which
  the scheduler read as "done" => clear the dirty bit => the re-queue blocks itself => that round never
  comes again. The only point of the three-valued verdict is to make "this round did not run" and "this
  version finished" impossible to confuse at the type level.
