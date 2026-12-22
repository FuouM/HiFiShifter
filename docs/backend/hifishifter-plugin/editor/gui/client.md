# client.rs

Source: `backend/hifishifter-plugin/src/editor/gui/client.rs`

Policy layer of the editor view: every decision, not one line of platform code. It used to be
everything in `editor/webview.rs` other than window creation: the pending budget, the slow lane,
the undo gate, geometry receipts, host-reply redelivery, the yield state machine, group ids,
`close_track_gaps` / `rename_clip_take` rewriting and the 600-line command dispatch table. Three
copies would inevitably drift, so there is one, shared by all three platforms.

## Why free functions + `Rc<RefCell<EditorClient>>` and not `&mut self` methods

Host callbacks re-enter. `history_jump` inside `deliver` is a host callback and may synchronously
come back into this module and change `host_replies`. The original code handled this with
`Rc<RefCell<..>>` plus a discipline of "release the borrow before calling the host", which is
twenty-odd explicit `drop`s / scopes, each commented. Turning that into `&mut self` would throw
them all away and rewrite them: pure risk, no benefit.

`port` is an `Rc<dyn EditorPort>` and not a reference because the port exists only after the window
is created (the WebView2 controller is asynchronous) while `EditorClient` is built before it.

## Constants

- `PENDING_TTL` (30 s): matches the `HostReply::until` window. A normal host round trip (one
  `get_timeline_state` + ARA reclaim) finishes in hundreds of ms; 30 s without a reply can only
  mean the request was dropped. The entry is removed so it cannot hold the budget forever.
- `SLOW_PENDING_TTL` (30 min): not `PENDING_TTL`, which answers "how long without a reply before a
  normal host round trip counts as lost". Slow-lane tasks take minutes (benchmark measured 31-134
  s), so the same number would judge "running" as "reply lost" and log the misleading
  `expired without a reply`. It is only a **tripwire** (the frontend gives up after 15 minutes; this
  leaves double margin) so a truly stuck entry does not hold the map forever; never expiring would
  turn "stuck" into "silent placeholder", a harder defect to find.
- `HOST_REPLY_RETRY_BUDGET` (64): the reply pump is driven by a 20 ms timer. Without a cap, a wait
  that never converges spins at 50 Hz until `until` (30 s is about 1500 `get_timeline_state`
  calls), each fighting for the same document transaction. With a budget the failure becomes an
  explicit terminal error within seconds. Budget and `until` must be chosen together: after the
  backoff sequence 20/40/80/160/320 ms it caps at 500 ms, and 24 attempts saturate at about 9.6 s,
  **dying before the 30 s window it serves**. Real hardware (REAPER + take FX reverse) fell into that
  gap: the host-side write-back had succeeded, the ARA document resync arrived at +11 s, and the
  completion gate had already reported a terminal error at 10.6 s. 64 attempts saturate at about
  30.1 s, at least the 30 s window: as long as the criterion still has a reason to wait the budget
  no longer runs out before the window; a wait that never converges still turns into the same
  terminal error when the window ends (`until` is the real upper bound).
- `host_reply_retry_backoff` starts at 20 ms because the host usually catches up with geometry in a
  frame or two; the first step keeps the timer rate so normal responsiveness is not sacrificed, and
  only "never converges" drops from 50 Hz to 2 Hz.
- `BIG_MESSAGE_BYTES` (1 MiB): a normal timeline refresh is tens to hundreds of KiB; beyond 1 MiB
  one message is already a "big object" that alone can make the render process hold a heap of the
  same order (JSON parse intermediates are typically 2-3x the payload). The log line is the first
  criterion for "is the payload the culprit".
- `OUTBOUND_REPORT_EVERY` (60 s): per-message logging would flood the diagnostics file. Cumulative
  volume is monotonic, so one increment per 60 s is enough to draw the KiB/s slope.
- `ROUTE_GRACE` (1500 ms): normal hosts finish `connect` -> `notify` within tens of ms after
  `attached` (measured in REAPER). More than 1.5 s unbound is not "slow" but "this host path does
  not exist", and only then should the `bind_sole_owner` fallback apply instead of leaving the user
  staring at an empty timeline.
- `RESPONSE_BUDGET` (8 MiB, outbound, one message): inbound is "how big the page may send", outbound
  "how big we might send"; a timeline snapshot is the whole project JSON, larger than any request.
- `QUEUE_BUDGET` (256): a normal start queues a dozen messages before readiness (bootstrap,
  history, timeline, some capability probes); 256 is more than ten times that, and beyond it the page
  never started. Keeping the oldest would then be worse, since the user most needs the **latest** state.
- `POST_FAILURE_LIMIT` (8): after a WebKit web process crash every `evaluateJavaScript` fails and the
  UI is a dead picture; continuing to deliver only raises `pending` to the budget and rejects all
  later commands, the "looks usable, actually dead" shape.
- `TRANSPORT_HEARTBEAT` (200 ms): an event that **never appears** looks identical to a dead channel
  in the log. 200 ms lets diagnostics see the channel run without turning the UI thread into a 50 Hz
  JSON factory. `TRANSPORT_FROZEN` (500 ms): the host samples at 30 Hz and pushes at 50 Hz; half a
  second without movement is far beyond scheduling jitter, while shorter would misreport a normal
  reflow or disk flush.

## `report_reply_finalized_without_retry`

The previous field import receipt was "criterion holds, no redelivery happened, not one word in the
log": an **unrecoverable verdict that did not say why**. The four reasons each point to one place:
`budget` exhausted, `window` expired, `lease` (edit lease changed), `queue` (actor queue rejected).
Without those four words the next investigation guesses again.

## `log_frontend_error`

The single sink for frontend-reported errors, shared by the VST3 `EditorClient` and the CLAP view
protocol: both are inbound paths but "the page reported an error" is the same thing, so same rate
key, same level, same line format; with two implementations the windows differ and one side floods
while the other stays silent.

Why rate limit per (message, detail) bucket instead of writing verbatim: the entry is **runtime
data driven**, every failing method name is a new error class. Writing each one verbatim once
amplified a terminal error (component closed but the page still polling) into 19,056 lines over 50
minutes, about 32 MB of rotated noise that drowned the real clues in a bug report. Now each class
gets at most one line per 10 s, and the count suppressed in the window is added before the next line
as a `[throttled]` summary. The key carries runtime data (method name, error summary, stack); without
truncation a stack with addresses / line numbers would put every occurrence into a fresh bucket.
64 characters tell invoke method names and error classes apart without making the key a new log
volume. Frontend errors are fault signals and are logged at warning level.

## `host_group_id_for`

A hash and not an "explicit sequence number": a sequence number would be `max+1` over the current
groups, and this handler on the UI thread may read an `editor.timeline` that does not yet contain
the previous grouping, so two quick groupings would get the same number and merge into one group.
A hash depends only on **this selection**: the same selection is identical (idempotent) regardless
of commit timing. It must be folded into the range: the old `raw & 0x7fff_ffff` gave values up to
`2^31-1` while the host accepts only `0..=HOST_GROUP_ID_MAX`; about 7% of groupings hit "invalid host
item group id" and the whole `set_clips_state_bulk` was rejected. After the modulo all 32 bits of
entropy are used and the value is inside the range.

## `InteractionIdentity`

Not just `authorize`: it needs a document, and the Capture form **never** has one; those dialogs
(folder picker, save as, open MIDI, export layout / theme / notebook) do not depend on "which
document" and would be unusable because of an unrelated precondition. So the identity is the owner
pointer plus an optional lease generation. Switching ARA documents on the same owner leaves the
owner pointer unchanged, and looking only at it would deliver a dialog's path to the new document.

## `EditorClient` fields

- `previous_focus`: handing the keyboard to the host must return focus to **where it was**, not an
  arbitrary ancestor window. `WM_KILLFOCUS`'s `wParam` is exactly the window about to get focus;
  it is recorded at that moment and preferred on return (see `host_key_relay`).
- `pending`: only removed on a reply (`retain_mut` in `pump`). A request that never replies
  (document closed, delivery failed, actor dropped it) would stay forever; reaching 32 (the budget
  everywhere) makes the view **reject every later command**. The timestamp lets the timer expire it,
  degrading "permanently broken" to "this one timed out". The budget travels with the request
  because slow-lane tasks take minutes (see `SLOW_PENDING_TTL`).
- `forwarded_keys`: dead on Linux, where keyboard events go straight to the WebView and the host
  never hands Ctrl+C to `IPlugView::keyDown`.
- `history_cache`: its first element is the connection binding identity (route token + rebind
  generation, `EditorLink::route_identity`), not `Arc::as_ptr`: once an address is reused an old
  pointer could hit a stale cache (undo history from the previous document).
- `owned`: "owned by the plugin" and not "yieldable": the yieldable set is the **unbound** keys, a
  complement that cannot be enumerated, while the keys the plugin owns are finite and the frontend
  can compute them. The native gate therefore refuses to deliver a key in the owned set.
- `relay_stats`: counted on the client, not in the state machine (pure logic, reset per session):
  "how many deliveries / refusals" is a fact about **this view**. With the user prompt removed these
  numbers are the only way to answer "is yielding working at all".
- `view_events`: non-reply events (failed-yield reports) are separate from `replies`: a reply
  matches one `invoke` by id and these have no id ("something happened in the background"); sharing
  a channel would force the frontend to guess which promise a message belongs to.
- `transport_pinned_since`: "stuck for 2408 ms" cannot say "first time or Nth"; with the start and
  the recovery line (`reason=recovered after_ms=...`) the pair is one fact with a beginning and an end
  instead of scattered alerts.
- `outbound_bytes`: message size is a direct input to render-process memory and used to be
  **invisible** (outbound was a single `bool`). That is why a reported Out of Memory could only be
  guessed at. `outbound_by_kind` splits it into reply (a whole-window reply like `get_param_frames`),
  state (coalesced hint events) and bulk (other notifications), which differ by two orders of
  magnitude; `outbound bytes=33 MB` alone says "large" but not which class.
- `RelayStats::by_target`: "pressed but nothing happened" has two causes (delivered to a window that
  ignores keys, or the host never received it); they look the same in a log and are fixed far apart,
  and this dimension lets one field log decide the direction. `RelayStats::slot`: unknown reasons
  fall into slot 0 (other): rather more "other" than silently dropping a refusal or disguising it as
  a known reason (which would misread a new variant as "key unsupported" and mislead debugging).

## `PendingRequest` / `expire_pending` / `pending_full`

The 32 slots guard "host-write replies that did not come back": each holds a host Undo block. A slow
task holds no host write while the editor keeps polling, so letting polling crowd it out of the budget
is exactly the failure being fixed. Only deleting the `pending` entry is not enough: `host_replies` /
`undo_requests` / `history_requests` are keyed by the same id, and leaving them leaks memory and keeps
the host Undo block open (`finish_request` is never reached). A slow-lane entry is only dropped when
truly stuck, and its wording must differ from "lost reply" or investigators would read "still
running" as "reply not arrived".

## `HostReply`

- `attempts` / `next_attempt`: the reply pump is driven by a 20 ms `WM_TIMER`, and while the criterion
  held it used to re-deliver **on every tick** (50 Hz until the 30 s `until`). The host usually
  catches up in a frame or two, so linear hot re-delivery turned "wait for convergence" into 1500
  pointless `get_timeline_state` calls competing with the render thread for the same document
  transaction. Now exponential backoff (20 -> 40 -> 80 ... <= 500 ms) with a total cap; beyond it the
  explicit terminal error is returned instead of spinning.
- `value`: the user-recoverable state of `edit_midi_take` ("content changed elsewhere") must reply
  `{ok:false, error, snapshot}` rather than `Err`, which the frontend would flatten into
  `BackendInvokeError: Backend invoke failed: plugin:edit_midi_take`, showing the user neither what
  happened nor what to do next. The regular reply is the timeline payload (shape decided by the
  actor), hence an explicit override.

## `ImportState`

The old criterion was only "region bound / not bound", filing "host item exists, only the ARA region
is not built" under failure. REAPER builds the region at the `beginEditing` boundary and the import
command always runs outside it, so this state is not "not ready yet" but "already done, just
invisible to the plugin". The success criterion must be a fact the host has **already confirmed**,
not one that only appears at some session boundary. The old criterion accepted only
`clip_for_host_item` (ARA region -> clip). The native file dialog blurs the plugin window and ends
the editing session, the import command runs entirely outside it, so the region necessarily comes
later than the command (field log: "an editing session starts 32-45 ms after the error, a new
region appears 60-73 ms later"). The item, take and source were all created correctly and the
command was judged failed by a fact that **had not happened yet**.

Contract: import success = the item exists. The reply's duty ends when the host hands back the item
GUID; the pending-import ledger (`DocumentSession::publish_pending_imports`) promotes it later. The
reply only answers whether the frontend should draw the hatched placeholder first. It used to be
wrong: the old code used this bit as a **completion gate** and judged it dead at 89 ms, while the host
needed 212-299 ms to publish the ARA graph (measured); the criterion was not "a fact we observed"
but "something the host will eventually do at its own pace", so the host's scheduling delay became our
failure rate.

## Write receipts (I-E2)

The authority for a successful write is "the value we wrote", not the host echo. Before, the **payload
echo** of fields like `clip_gain` was the criterion for write-back success. But the payload is the
product of another asynchronous path (editor timeline -> atlas projection -> serialization), so
judging a synchronous write by its progress is wrong two ways: a slow echo gives a false "host has not
caught up", and a wrong field (`clip_gain`, fixed in that round, was never written out by the host
projection) **never** matches; after 24 backoff retries (about 10.6 s) it ended in the terminal error,
the frontend rolled back the optimistic update with `rejectWithValue` and the user saw "host correct,
clip snaps back in the plugin". Now: whether the write succeeded is answered by `execute_managed`'s
return code and structural read-back (the host's **direct answer**, stronger than any echo); an echo
that differs from `after` only logs a rate-limited diagnostic (to find hosts whose setter returns 0
without taking effect); and before the payload reaches the frontend the bits this patch wrote are
overlaid with `after`, or the frontend would apply a whole stale payload and snap back visually. Gain
divergences name the layer (item / take / payload projection), since "clip X gain=4 expected 1" cannot
say which of the three layers is wrong.

## Host key relay

`apply_relay_effects` only does three mechanical things (deliver, bookkeeping, one diagnostic line)
because `host_key_relay::Arbiter` must stay pure logic (unit-testable, no windows / COM / logs).
`refuse_relay` logs one line and does not speak to the user: the only way out of a failure is "click
the host window", which needs no half-cropped status-bar warning; evidence is the job of logs and the
diagnostics bundle (the `hostKeyRelay` readout). `relay_observable`: `Reading { playing }` is the only
hard evidence that "the host received this key" and it only flips on play / pause; a metronome or local
recording never moves it and probing them wastes 90 ms and then takes "host did not move" as a
conclusion that was never valid. `log_relay`: delivery is already limited by the state machine's 60 ms
hard interval and "20 per 10 s", but **refusals** are not (probe in flight, key not in the table,
foreground not the host, ...), so they are rate-limited per text bucket: at most one line per 10 s in
steady state, neither flooding nor hiding the rhythm. `previous_focus` / `note_focus_regained`: the
"host handles this key" bookkeeping is per key, and its criterion (whether `playing` flips within the
probe window) can be polluted by things unrelated to a yield; returning from another window is the
clearest moment of "I want the plugin to handle these keys next", so bookkeeping restarts there. The
yield switch (`Gate`) is a session-level conclusion ("does this host have a yield primitive") and does
not expire because the user clicked elsewhere.

## `on_process_failed` / `on_page_heap` / `reset_page` / `mark_dead` / `on_page_ready`

- `on_process_failed`: earlier and more precise than "consecutive delivery failures", which needs
  several ticks to reach a conclusion and cannot tell "page busy" from "page dead". The signal is
  WebView2's own verdict and carries kind / reason / exit code, which together answer "is it OOM".
- `on_page_heap`: only the page sees its JS heap (Chromium); `performance.memory` is the only source
  that needs no DevTools protocol. The curve distinguishes "monotonic rise" from "steady jitter",
  the only basis for "is it a leak".
- `reset_page`: the old page's requests will never get replies; kept, the new page would wait 30 s
  for them to time out before getting command budget, and queued old messages would be delivered at
  once when the new page is ready, flooding "this generation's UI" with "the last generation's state".
- `mark_dead`: the two WebKit platforms have **no** synchronous delivery return value so a consecutive
  failure count would never reach a conclusion; each has a definite signal, and handing the verdict in
  is more accurate than Policy guessing and cheaper than three copies of the criterion. WebView2 has a
  synchronous result so the count suffices there, hence `allow(dead_code)`.
- `on_page_ready`: called by the platform at "navigation complete" (the page script has installed its
  listener) and again by the page's own `plugin_ready` at the end of its script. Both are idempotent;
  the later one only adds a log line. A log line is cheaper than betting on one platform's ordering.
- `post`: queueing returns `true` because callers use the result to decide "stop this batch", and the
  queue is a normal start-up state that must not truncate following messages. A full queue means the
  page never started, and then the user **must** see a sentence, or the UI is an empty panel while the
  log sits in a host log directory nobody opens. Large messages get their own line because it is the
  only reading that points at **which message** killed the render process; it must carry kind and
  view or "which message is 1.9 MB" needs a source read.
- `forward_edit_key`: auto-repeat from a held key is delivered repeatedly by the host while the page
  side distinguishes by `repeat`; "is this key pressed and not yet released" belongs to Policy, the
  platform only delivers keys.
- `close`: bookkeeping before closing the port so the host does not wait for a finish that will never
  come after `release_view`; the platform then destroys the port (it owns the native view). "View
  destroyed" must be visible to leader election immediately, or a closed view keeps its "has a view"
  priority until the next `host_heartbeat`.

## `host_tick` / `host_heartbeat`

`host_tick` must run on the **host UI thread**. Cases 1/2 call it from the view timer; in case 3
(GTK on a private thread) the timer is on another thread and cannot reach the host, so the host's
next `IPlugView` callback does it instead (the `host_tick` call site in `view.rs`) with coarser
merging. The order cannot change: private state notification must precede a possibly-finishing Undo
block; the other way round marks dirty after the host already recorded the state.

`host_heartbeat` is a separate function because on Linux the editor is a separate process (case B)
and the GTK timer runs on the plugin's own thread, which **must not touch host APIs**. This work used
to hang on `client::tick`, which was only called in case A, so in case B none of it ran: the clock was
not sampled (cursor stood still, offset grew), Undo blocks were not finished, and `setDirty` was never
flushed (the host never learned the project was dirty). Now it has one caller, the
`host/reaper/host_timer` beat (plus the case A timer): two drivers, one implementation, identical
behavior in both forms.

One leader per document: round-robin over 53 instances visits each only every ~510 ms, while the
"view timer recovery" threshold is 500 ms, so every visit would count as a foreground recovery,
document-level sampling instants would be cleared again and again and the inventory enumerated whole
each time. After grouping, transport / inventory / model finish have one lane per document and the
instance count no longer multiplies into the beat. Non-leaders only sample their own bypass (an
instance-level fact: each REAPER region has its own FX state); transport, inventory and geometry are
document-level facts the leader does once. The two key lanes alternate so one busy lane cannot starve
the other (Undo finish hangs on the link lane).

`ui_tick` touches only client state and calls **no host API**, so it can run on any thread; it is
separate from `host_heartbeat` so case B keeps working on the GTK timer. Its stalled-import check is
the only observation point in the plugin independent of host pacing: if the host never sends an ARA
graph the publish path never runs and nobody could tell the user "the item was created, the audio did
not come"; each import is reported once (`take_stalled_imports`).

`pump`: the queue is drained instead of taking 64 per beat; with a backlog, "64 per beat" spreads a
1.9 MB flood over many beats, each of which still blocks the host thread once, and coalescing only
makes sense after draining (100 state events become 1). Dropping events by budget must be reported:
"dropped by budget" and "never produced" look identical on the page.

## `push_transport`

Pushing instead of polling: polling is request-response, so one slow reply, one pending dedup or one
out-of-order drop becomes a visible stall, while this readout is an **atomic read** that costs almost
nothing to produce; following the view timer removes the round-trip latency from the path.

The frozen-position handling: "cursor stuck" has three causes (source stalled / source repeating one
value / frontend not consuming) that look alike in logs. The line carries **source, age and locating
window** so one field report decides which; a recovery line with `after_ms` makes "how long, did it
recover" a pair of facts. It is INFO and once per stalled stretch: the host reporting `is_playing=true`
with a still position is a **readout**, not an error (the playback engine may be waiting on its own
disk / render thread). Real errors are explained by `after_ms` plus the frontend's extrapolation state.
Info cannot use the rate limiter (see `check-log-levels.py`), so the state edge "entering the stall"
decides output: one line per stall, one more on recovery. The recovery line is also deliberately not
rate-limited: the limiter key would swallow the second recovery of a "recovered, stalled again" and
that is exactly the one worth seeing. The payload has the same shape as `get_playback_state` (see
`TransportView::to_json`): a version lacking `ok` made the frontend reducer drop **every** push. When
the position is frozen the frontend is told to stop extrapolating, reusing its existing
`waiting_for_render` semantics (keep playing state, freeze the cursor, zero the extrapolation
anchor); before this the old implementation only logged `transport pinned` and the UI kept
extrapolating at 1x: "cursor moves, sound does not", then a jump at recovery.

## `try_route_fallback`

The identity between editor and processor is established only by the host's `IConnectionPoint`
handshake (the single write point of `EditorLink::bind`). When a host does not complete it (ordinary
FX form on some hosts) the UI opens but every command replies "FX editor not connected to its
processor yet" and the timeline has no track. It is tried **once** because the verdict depends on
"how many live instances are in the process", a number that only changes in one direction (grows)
while the view lives; retrying every 20 ms computes the same thing 50 times a second and overwrites
the real original cause. It logs a warning because the fact that this host did not complete the VST3
editor handshake and the instance works via the fallback must be readable from logs.

## `report_outbound`

An **increment**, not the total: the total only grows and draws no slope, while "the whole timeline is
resent on every host change" only shows in the slope.

## Inline commands in `on_message`

- Early-return logging: the three early returns are the only blind spot on "did the command arrive":
  neither accepted nor rejected, identical to "never sent" in the log; they used to be bare `return`s
  so "clicked, nothing happened" could not be attributed. They are rate-limited (10 s window, the
  suppressed count summarized as `[throttled] N message(s) suppressed` before the next line) because
  this is on the path of every frontend message and a normal session may also produce rejected probes;
  the fault signal does not vanish, it only does not repeat. The payload is not printed (it may be a
  probe, an old message or truncated JSON; printing 120 bytes would turn the log into a payload dump).
- `PAGE_HEAP`: malformed readings are swallowed because it is a diagnostics channel, not a functional
  one. A reply is still required: the frontend sends it with `invoke`, which hangs to the 30 s timeout
  and holds a `pending` slot if unanswered; a 15 s report would exhaust the 32-slot budget within half
  a session, yet another cause of "the UI suddenly does not respond". The same applies to
  `PAGE_READY`: a message meant to "prove the channel works" timing out first is the worst first
  impression. A grouping error also replies explicitly for the same reason, and "grouping did nothing"
  would otherwise look the same in the log as "never sent".
- The host-thread mark: this is the WebView2 / WebKit message callback (host UI thread). With the
  mark, "this thread must not wait on long locks" becomes a decidable fact (see `host::thread_mark`)
  instead of a comment.
- `close_track_gaps`: do not take `editor.timeline`. This is the **host UI thread**; the actor holds
  that lock during a whole projection, and a host thread queued behind it stops pumping messages
  while the actor's delivery needs the host thread to pump: that is the ABBA behind "host not
  responding after import + `plugin_get_apply_state` timeout". Read a **lock-free** clip index
  instead: the reader clones one Arc, holds it for nanoseconds and never across `post_message`. The
  same applies to `rename_clip_take`. Only the active take's name reaches the host
  (`set_clip_state{name}` writes the item's current take name; `SetTakeName` acts on take pointers and
  ARA only knows the active take). The explicit error ("only the active take can be renamed") replaces
  the catch-all `Command unavailable in plug-in mode`, because the former is actionable.
- Per-take direction (reverse) and channel mode land by take GUID: direction is the
  `<SOURCE SECTION MODE>` structure (chunk rewrite / host action), channel mode is `I_CHANMODE` on the
  take pointer; neither changes take structure so the ARA region <-> item correspondence is
  unaffected. They are rewritten into host-side `set_clip_state` fields so the plan/write preflight,
  Undo, rollback and completion gate apply (the active take folds into the clip-level patch, sibling
  takes go the per-take path).
- `get_runtime_info` / `plugin_get_apply_state` / `write_clipboard_text` are answered inline:
  startup probes happen the moment the host reopens a project while `editor_session()` may be loading
  the model or creating the actor; they need only the owner's atomics and must not queue behind the
  session (that was the source of the 30 s `get_runtime_info` timeout). Even without an `owner` the
  status-bar heartbeat answers: letting it use the generic path fails `editor_session()?` and the
  frontend draws a `Backend invoke failed` red bar though the plugin merely "has not started work".
  The degraded answer has the same shape as the normal one so the frontend needs no special case.
  `plugin_get_apply_state` is polled every 250 ms and reads the actor-written cache instead of
  `editor.state()`: on the GUI thread at 4 Hz, `state()` takes `timeline` / `render_task` and several
  document tables; when the actor holds `timeline` inside a command while delivering to the WebView, the
  GUI thread blocks on that lock while the delivery needs the GUI thread to pump: an ABBA, seen in the
  field as a red status-bar `BackendInvokeError: ... plugin_get_apply_state`. The cache is written by
  the actor in `emit_state` at the end of each command and readers clone one Arc. Clipboard copy is a
  user-gesture-driven one-shot that must reach the native clipboard at once; queued behind the actor
  it would lose the gesture and the native WebView stops granting permission.
- `import_audio_item`: the protocol's three layers used to disagree. The frontend treated `null` as
  "let the plugin decide (= current track)", `invoke` passed it through, and this code read "field
  present and null" as **create a new host track**, so the ordinary File -> Import audio created a
  REAPER track every time; that track was not adopted by this instance, so its item never entered the
  inventory and the imported clip stayed at "waiting for host audio", with a region-less sequence row
  appearing from nowhere on the timeline. Now `null` means exactly one thing (explicitly create new) and
  "unspecified" is a **missing field**, consistent between this code and the standalone App's
  `import_audio_item`. The undo group must live and die with the host write (`UndoRequestGuard`): the
  path in between is full of `?`, and a missed finish keeps the host undo block open forever while
  `HostUndo::pending` stuck at true suspends automatic synthesis as well. The guard is entered **after**
  `_undo` (Drop runs in reverse, so the host call ends first and the undo group closes last; the group
  must still be open during the host write). Its scope is exactly the host write: it covers
  `create_audio_track` and `import_audio` (both make the host call ARA back **synchronously**:
  `beginEditing` / `endEditing`); without it that callback waits for the prepare worker, which is where
  the field hang happened (`AppHangB1`). It must **end here** because the peak build is a **new** host
  call: REAPER queues peak jobs into its own idle time, and requesting it inside the callback uses that
  idle slot up, the cause of "no waveform after import, switch windows to see it" (see `kick_peaks` in
  `host/reaper/media.rs`). So the `let (created, imported) = {...}` block is the whole guard scope and
  peaks are kicked as soon as it ends, before the error branch since only success needs peaks (on
  failure `CreatedItem::drop` already deleted the item). (I-P1) A newly created track must enter this
  instance's scope in the **same request**: `create_audio_track` inserts it after the anchor, a
  **sibling** of this track, while the inventory enumerates "this track + folder descendants +
  adopted" (`ui_folder_tracks`); not adopted, it would be missed the next round, existing in the host
  but constructively invisible to the plugin, so the imported clip stays `state=absent` and the empty
  ARA region sequence is drawn as a row: "an extra track after import, fine only after reload". The
  adoption record must also live and die with the host track: `CreatedTrack::drop` only deletes the
  track when it is still empty and holds only its own added FX; when that criterion fails (the host put
  half an item in, or the track handle check failed) the track **stays**, and leaving it in the adoption
  table makes the next enumeration draw an empty track from nowhere. `[import] requested=... track=...
  item=...` is logged separately because the `[import] state=...` line answers "what was the criterion"
  but not "which track did this import **land** on"; state + landing + item GUID form one evidence chain
  (correlated with the receipt line by item).
- MIDI commands live in the view layer because the write-back must go through the host thread and a
  host_undo block; the actor thread only has the timeline model and no take pointer. `edit_midi_take`
  reads the host first and applies the patch on the host's current content (the host may have been
  edited by the user while the editor was open); the patch's `expectedHash` is a CAS and a conflict is
  rejected, not overwritten. `set_midi_pitch_source` is in the GUI layer because `keepIndices` writes
  the other notes' mute flags back to the host; the old implementation only changed the timeline in the
  actor and the next inventory refresh overwrote it: the user saw "the switch is on but the derived line
  is missing". The target track must be the **bare host identity**: the frontend holds the editor
  timeline id (with a `hfs-ui-{pid}-{n}-` prefix) while `ui_tracks[].id` stores the host identity, so a
  direct comparison never matches and every import failed with "MIDI target track not in host
  inventory"; the conversion is concentrated in `EditorSession::host_track_id` (the same one audio import
  uses). The BPM options (note BPM mode / specified BPM) used to be ignored on this plugin path, so the
  same MIDI file landed with a different length in the App and in the plugin ("rhythm wrong in the
  plugin"); the scaling rule is now identical to the App's `import_midi_as_take`. "Import as project
  BPM" cannot be done in the plugin (the project BPM belongs to the host) so the MIDI's own tempo is
  kept, which is what the App path does after it has set the project BPM (no second scaling). The role
  has no host field: the host MIDI take has no "pitch reference" concept and the next inventory refresh
  overwrites `midi_take` with the host snapshot and resets the role to MIDI Take, so it is recorded as a
  clip-level default role in a plugin-private table (keyed by clip identity, see `midi_clip_role_key`)
  that assembly and presentation seed from afterwards. After a fallback read (`NotesOnly`) no CC / PB /
  SysEx / Meta was read, so a whole-table write-back would delete the user's content on those lanes; the
  write is refused rather than silently destroying data the user cannot see.
- `create_host_track` is a separate "add host track" entry. It is not `add_track`, which creates
  **plugin-owned** tracks and is cut by the `pluginAllowsAction` `track.*` rule; this one creates a
  **host** track and the two meanings cannot share one name. The insert position is anchored: the user
  means "the bottom of **what this instance can see**", not the bottom of the whole project, which would
  put the new track below tracks of other FX instances; adopted tracks count as visible, or repeated
  creation would stack each new track back on top. The new track is registered before commit: it is a
  sibling outside the inventory's enumeration scope and would otherwise be missed in the next round,
  and the user would see "in the host, not in the plugin".
- Diagnostics export: slim (not the App's full bundle, which runs an inference-device benchmark that can
  hard-crash on bad GPU / drivers; crashing in a DAW process takes the user's whole session; the
  benchmark stays rejected in the plugin, see `commands.rs`). The reply is sent on the slow lane:
  packing reads up to two 32 MB logs and deflates, and the host UI thread would be unresponsive for the
  whole export if it wrote synchronously (frontend budget 5 minutes). The reads below it (host version,
  clock, renderer diagnostics, settings) are pure reads + JSON and available only on the UI thread, so
  they stay: "**snapshot on the UI thread, then hand slow I/O off**". The generic tail reply must **not**
  be taken again or the same id would get two replies. Items in the bundle: the Capture form has no
  document (the clock falls back to the owner's own, renderer list empty) and the bundle must export in
  both forms since it is the first thing needed on a bug report; the yield readout is the only thing
  left that answers "is it working" after the user prompt was removed; the host name comes from
  `IHostApplication::getName` (diagnostics only, never branched on) and its three identity sources
  (native adapter / process-level probe / entry self-report) are collected in
  `ExtensionOwner::host_app_name` (CLAP has no IHostApplication and self-reports through
  `clap_host_t.name`); the current edit backend and capability bits show at a glance "is it the
  read-only ARA-only backend"; the audio-thread panic count (caught by catch_unwind; the audio thread
  cannot write logs, only count) is read from the shared layer (`crate::audio_stats`) because both
  formats write the same group of atomics at their process entry and a VST3-private static would report
  0 for CLAP sessions; slow audio blocks (>50 ms) count and peak ms are atomics only, answering "was
  the audio thread dragging while the host froze" instead of fighting for a log lock on the audio
  thread (which would violate RT discipline at the worst moment); the ARA archive channel readout (did
  the host call it, bytes handed in / out, stale payloads handed back, when merges happened) so that
  "edits disappear after reopening" is not just silence; the slow-lane state, since "a long task is
  stuck here" is the fact hardest to guess from logs; the editor routing per live link (host handshake /
  sole-instance fallback / never connected: three different next steps when the UI is empty); and the
  parameter view (which copy the editor reads, root-track parameter count, whether the split window
  derivation is registered), where the fingerprint shows only 8 digits (for log alignment, not for
  humans) and `workspace_view` is read once because it runs an atlas projection.
- Native dialogs (diagnostics, MIDI, layout / theme / vibrato presets, notebook export): the dialog
  must be on the UI thread because `IFileSaveDialog` / `IFileOpenDialog` need a parent HWND, which
  exists only there (the same reason for the folder picker). They are modal, so the user may close the
  window or switch instance meanwhile; the lease is checked before and after and a changed lease means
  the path is not delivered. Pure data exports (layout / theme / vibrato presets) save JSON the
  frontend already computed and touch no host, audio or timeline, so they mean the same on ARA-only
  hosts as in the App. `.midi` is accepted too because the vocabulary has two MIDI extensions as in the
  App (the plugin used to accept only `.mid`, so a `.midi` file named by App habit could not be picked).
- Playback (`play_original` / `play_synthesized` / `stop_audio`): the host callback may re-enter
  synchronously, so no EditorClient / session lock is held. Every request is delivered: ARA playback
  requests are pinned to the **model thread**, and the "queued" verdict means the host did not come back
  to the model thread within our short wait; the request stays in the queue for the next callback and is
  **not** void (voiding it is the shape of "pressed play, nothing happened, plus an extra red bar").
  ARA only has Stop; after pausing, the cursor is located to the actual stop point, and both go in
  **one** delivery or the second ticket would judge the first as superseded, so only the locate runs and
  the stop is lost. `set_transport` seek is delivered too because the same model-thread guard applies;
  that write-back used to fail on all 30 calls, so "click the timeline to jump" never reached the host.
  The intent is recorded before delivery since delivery is asynchronous (the host may execute hundreds of
  ms later) while polling / push reads from the next beat; without that window the frontend would first
  see the new position and then be pulled back by an old readout, the "jumps over and back" the user
  sees. Queued is accepted because a locate is an intent that must eventually take effect, not a readout
  that must complete on the spot, and the real host cursor is synchronized before the reply so the last
  UI tick's old position is not published.
- Edit commands (`set_clip_state` etc.): the completion gate needs the host fade-axis version since
  shape presets land in different fields on the new and old axes, so the expected values differ (see
  `HostEditPlan::receipt`). `checkpoint` is declared by the caller (only the last stroke of a streamed
  commit ends the batch); it used to be hard-coded `true`, so any caller that commits frame by frame
  would flood the host undo stack. The default stays true: committing a whole stroke at once is normal.
- History (`get_history_state` / `history_step` / `history_seek`) is handled unconditionally and not
  guarded by `is_some()`: those arms used to match only when the host provided an undo stack, so a
  non-REAPER host fell into the `Some(command)` branch below and was silently dropped, and Ctrl+Z did
  nothing. "No host undo stack" is now an **implementation** (`LocalHistory`) and
  `history_authority()` always returns an authority (see `host::history`). The document is not fetched
  first: there are two implementations (host stack needs a document, local stack does not), and fetching
  first made the Capture form, which has **only** the local stack, fail even to "read the history
  state". A host authority stack uses the async path and must wait for in-flight writes to settle before
  jumping, or it would jump into a half state. It is compared against `"host"`, the value
  `ProjectHistory::backend()` returns (renamed in the de-branding): the old comparison against
  `"reaper"` made `uses_host` constantly false, so REAPER's host undo / redo actually went through the
  local stack and the whole `history_jump*` path was unreachable. Host mode always goes to the host: a
  param gesture now has a real host undo entry (an anchor); a host step moves the cursor and
  `service_param_history` loads the same `ParamHistory` snapshot back by host_entry. There is no longer
  any bitmap routing by "is the current position a param step", which made one button jump between two
  history indices. Without a host undo stack (`LocalHistory`) the local history in the session queue is
  used: a local authority stack shares the queue with normal commands, so local commands are ordered
  after queued writes naturally, need no extra barrier and are not blocked by the `host_undo.pending`
  gate. The host can only step one entry at a time, so only the "direction" or "target entry" is passed
  down and `history_jump_to` converges by the real distance (the old 10 000-step cap is gone). The
  `[undo] step` line here and the plugin-side line in `editor/commands.rs` are two sites of the same
  readout; together they answer "what did that undo do", which had no answer before.
- Host key relay commands (`host_key_relay` / `host_key_focus` / `host_key_owned_set`) are inline in
  the view layer because all state is on EditorClient (state machine, platform primitive, pending
  events) while session dispatch only reaches `EditorSession`, the same route as `set_transport` taking
  the host playback control. The reply is immediate: the probe (90 ms) and the observation window
  (400 ms) come **later**, and the frontend now only needs "does this press get taken over"; delaying the
  reply until after the probe would make a second press of a rapid sequence always hit "in-flight". The
  two entries differ in the state machine: a binding was hit but the capability matrix refused (`action`
  non-empty, needs the probe against double firing) vs no binding hit (`action` empty, delivered
  directly); here the difference is only forwarded faithfully. The closure returns
  `windows::core::Result` (COM) while a failed command must become `Err(String)` for the common reply
  branch, and mixing the two error types would make `?` look for a non-existent `From<&str>`, so the
  branch is explicit. A key not in the table / an invalid payload makes the yield not hold: the reply
  says so and the frontend falls back to its old wording, instead of failing the whole command, which
  would also trigger the frontend error reporting (more noise). `host_key_focus` hands keyboard focus
  back to the host and is the **deterministic** yield path (delivers no key, only changes focus):
  posting window messages depends on the host's mood (some hosts only look at their own foreground focus
  window), so when delivery does not work the user needs at least one path that is sure to work; the
  price is that focus really leaves and one must click the plugin to come back, so it is an explicit
  menu item, never the default. Its failure is raised to Warn: it used to fail **completely silently**
  (the menu item swallowed `ok:false`), so "handed back but the host did not accept" and "never executed"
  were indistinguishable to the user, which is where "seems to do nothing at all" came from.
- Capture commands are intercepted in the view layer because all their state is on `ExtensionOwner`
  (capture store, take, observation bits) while session dispatch only reaches `EditorSession`, which
  cannot reach the owner; `link.owner()` is already here.
- Slow-lane commands take no one of the 32 pending slots and are not judged by 30 s (see
  `SLOW_PENDING_TTL`); the single criterion source is `commands::lane`.
- `begin_undo_group` / `end_undo_group`: the label must be stored **before** the block opens: the block
  opens at the first real write and the `Undo_EndBlock2` label can only be given then; an empty gesture
  must create no undo record, so "store the label first, take it when the block opens" is the only
  correct order. Param gestures (`param_*`) only change the plugin's own curves and the host would not
  create an undo entry for them, so a P_EXT anchor buys a real host entry; geometry / import gestures
  already change the host state. The order is **hard-coded here and does not depend on the relative
  timing of the heartbeat**: at `Undo_EndBlock2` the host decides whether to write our component state
  into the undo point, which depends on whether we declared dirty (`IComponentHandler2::setDirty`); the
  old implementation left `setDirty` to the 20 ms heartbeat while the block is closed **synchronously**,
  so "close the block, mark dirty later" became normal, the undo point had no state of ours and after
  Ctrl+Z the param line did not move at all.
- Command failure exit: exactly one log line here, because this is the **only** common exit of all
  client-side command failures. It used to return the error only to the frontend: when the frontend
  reported `Invoke failed: set_param_frames` the plugin side had no reason on record and "which branch
  did the command reach" could not be told apart. Keyed per command (`cmd_failed:<command>`), so a
  command retried at high frequency takes one line per 10 s with the suppressed count, and different
  commands count separately and do not mask each other. The same rule as the actor side applies:
  errors the frontend handles deterministically are not faults (`errors::is_caller_handled`).
  `errorKind` lets the frontend tell "transient failure" from "session finished"; the latter must make
  the frontend **stop polling** and show it faithfully instead of re-asking every 250 ms a question that
  will never get better (see `editor::classify_error`).

## `BootstrapFlags`

A separate type because the frontend decides which operations to open from these flags
(`services/hostCapabilities.ts`); inlined in a 300-line browser-configuration function **nobody could
write a test for**, and it had gone wrong once (`trackGrouping` was written to reuse `audioImport`, see
`BootstrapFlags::to_json`). The host write capabilities no longer occupy one boolean each:
`clip_editing` / `clip_splitting` / `clip_clipboard` / `audio_import` / `track_creation` once
coexisted with `hostCapabilities` and were computed in **two places** (one by this instance's native
extension, one by `project_history_host()`), so the two criteria inevitably drifted. They now exist
only in `host_capabilities` (computed in one place by
`ExtensionOwner::effective_host_capabilities`) and the frontend reads one place.

- `transport_control` is not in `hostCapabilities` because it describes whether the **plugin** can send
  a playback request to the host, not whether the host can supply transport readouts (that is
  `HostCapabilities::transport`). The two are different: an available ARA playback controller does not
  mean the host feeds the playback position to the plugin, and vice versa.
- `fade_axes` is an enum and not a boolean because "can it be edited" and "which axis set is edited" are
  two things: on a new-axis host there is no shape number to write and the UI must translate presets
  into a `(curvature, S)` pair. `None` = the version cannot be read, so the whole block stays read-only
  (no guessing). The mapping is measured (`hifishifter_kernel::fade_axes`), so a new-axis host **also**
  shows the seven preset buttons; an older comment said the preset mapping was not calibrated and only a
  continuous slider was given, and that limit disappeared with the measurement.
- `history_backend` is needed because the two stacks share the same "operation record" panel but
  `label` means something different: a local stack's is an op key (localized by `history_op_*`), a host
  stack's is the host's own readable string (shown verbatim); without this discriminator the frontend
  could only prefix indiscriminately, which is exactly how raw key names like `history_op_Move items`
  got shown to users.
- `host_kind`: on non-REAPER hosts clip geometry is **read-only** (ARA 2.0 does not let a plugin change
  region geometry); the frontend shows a read-only banner rather than letting the user click a write
  operation and hit an error.
- `capture_caps` are **observation** bits and not capability bits: they describe what the host
  **actually** did (did it give a position, did it give audio, did it go offline), which hosts never
  declare; the frontend chooses the guidance text from them: having seen a position, one can record;
  not having seen one, say "this host does not hand the playback position to the plugin" instead of
  letting the user guess at a button that clicks but never progresses.
- `trackGrouping` is the constant `true` and not a reuse of `mediaImport`: it guards
  `move_private_track` (`editor/session.rs`), a path that only changes the plugin's own timeline and
  private parameter grouping and by its comment calls "no host track setter", so it **needs no host
  write capability**. It used to be written as `"trackGrouping": audio_import`, so a pure plugin
  parameter-grouping feature was gated by "can audio be imported": on a host without media APIs, track
  dragging in the plugin would silently fail although it never needed that API.

`bootstrap_capabilities` is exposed separately because the CLAP shell has no `EditorLink` but needs the
same capability facts: `hostKind` decides how the frontend splits by form and `captureCaps` decides the
recording guidance; a shell composing its own copy would drift, and drift means "the same host shows
different capabilities under two formats". The form is settled first: the window may open while still
in the ARA binding grace period, and without evaluating on demand `hostKind` would stay at `ara_only`
and a non-ARA host would be treated as ARA-only. The ARA discovery readout lives in the shared bootstrap
because "did the host treat this plugin as an ARA plugin" is independent of the shell format; it comes
from the same atomic of the shared diagnostics layer (triggered by an entry-level factory query or an
instance-level extension query), and letting each shell compose its own would produce contradictions
like CLAP reporting "never asked" while the diagnostics bundle reports "asked". The route state
(`editorRoute`) lets the frontend tell "still waiting for the host" from "host never connected" and
decide whether to prompt; it is not in `BootstrapFlags` because that is a `Copy` pure capability
snapshot and these fields carry a possibly long reason string.

## Tests

- Slow-lane requests take no pending slot, and slow requests get a minutes-level budget (see
  `SLOW_PENDING_TTL`); otherwise polling evicts a running benchmark and the misleading
  `expired without a reply` appears.
- `host_reply_retry_backoff_grows_and_is_capped`: before, as long as the wait criterion held, the pump
  re-delivered once per tick (50 Hz until the 30 s `until`); a wait that never converges meant about
  1500 `get_timeline_state` calls, each fighting the render thread for one document transaction.
  Backoff must be monotonic non-decreasing, its first step at the timer rate (not sacrificing normal
  responsiveness) and capped.
- Group ids: the old `& 0x7fff_ffff` implementation gave values up to `2^31-1`, and about 7% of
  groupings were rejected whole by `host_edit` with "invalid host item group id"; the samples contain
  values the old implementation would reject and they must now fold into the range, the distribution
  should cover the upper half (or entropy after folding is unproven), and the same selection must map
  to the same group (regrouping must not keep renumbering).
