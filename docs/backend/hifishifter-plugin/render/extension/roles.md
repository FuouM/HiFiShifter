# roles.rs

Source: `backend/hifishifter-plugin/src/render/extension/roles.rs`

Roles, snapshot availability and host transport observation for `ExtensionOwner`,
including the host-bypass reading (a per-instance, time-stamped verdict about whether the
host put the FX into the signal chain).

## `BYPASS_VERDICT_TTL`

Why a validity period is needed: the reading comes from one host query, and the host may
switch tracks, switch projects, unload the FX or even swap in another project inside the
process. An expired reading that keeps **blocking** rendering means no sound after the user
un-bypasses; an expired reading that keeps **allowing** rendering is the reported "bypassed
but still rendering". Neither is acceptable, so expired readings always abstain (back to
"render as usual").

Why 5 seconds: the session heartbeat (`DocumentSession::service_host_bypass_samples`)
polls one instance every 750 ms and the editor instance's view timer samples every 100 ms.
5 s is six heartbeats: enough to tolerate a few host-busy timeouts and far below the scale
at which "the user would assume it took effect".

## `bypass_clock_ms`

Why not `Instant`: these stamps are read on the audio/render threads (see
`ExtensionOwner::fresh_host_bypass`) and an `Instant` cannot live in an atomic.
Milliseconds since process start need no lock and are monotonic even if the user sets the
system clock back.

## `ExtensionOwner::prepare_request_count`

`prepare_requests` exists only under `#[cfg(test)]`, so the field cannot get cross-module
`pub` visibility without changing the non-test build shape. A reader compiled only in tests
disappears from production builds and adds no visible atomic.

## `ExtensionOwner::await_preparation_idle`

Tests trigger background tasks through `prepare_renderers`, while the fixture document is
dropped when the test ends. A bounded wait keeps the end of a test from racing a task that
is still running (without it there were sporadic access violations indistinguishable from
real regressions).

## `ExtensionOwner::preparation`

Returns an `Arc` rather than a guard: callers perform operations that may block briefly
(`state()` / `request()`) on the queue; doing that while holding the slot lock would stall
"swap the queue" (rebind).

## `ExtensionOwner::ensure_preparation`

`is_closed()` must be checked: after `stop_editor()` closes a queue, the `Arc` can still be
held for a moment by the queue's own worker or a UI reading. Checking only
`Option::is_none()` would miss "a dead queue sits in the slot", the most common shape on
rebind.

Rollback valve: pooling was the biggest structural change of its round, so it must be
possible to switch back in one line: `HFS_PREPARE_DEDICATED=1` returns every instance to
the old "one thread per instance" form.

Failure to build the queue is only logged: the binding itself stays valid, and without a
queue the snapshot merely stays "not ready", which is exposed by the synthesis-in-progress
reading of `HostAudioState`; it need not fail the binding.

## `ExtensionOwner::is_non_playback`

Kept apart from `is_editor_only()`: the latter also requires "another playback instance on
the document", because that decides **whether to pass through**. "Which instance carries the
user's window" depends on the role alone. In Cubase's single-instance shape this instance is
both "the only GUI" and "the one taking over rendering"; the answers coincide there but the
criteria differ.

## `ExtensionOwner::has_prepared_snapshot`

When a document has no instance holding the playback role, one instance must be picked to
take over rendering. Picking an instance that never ran `prepare()` only moves the silence
from one instance to another; only an instance that already published a snapshot can really
sound. See `DocumentSession::report_playback_ownership`.

## `ExtensionOwner::processed_snapshot_ready`

It cannot always probe `snapshots[0]`: what is actually read is
`snapshots[snapshot_index_for_rate(...)]`; 48 kHz projects and multiples read index 1.
Probing the wrong publisher would report "the real one is not ready yet" as ready, so
`layered == false`, the output is pre-cleared and then zeros are written sample by sample
(the "sometimes no sound at all" the user hears).

## `ExtensionOwner::roles_bits`

The `bind document` line is `INFO`, while field logs may be at a higher threshold (a
Cubase session had no INFO line at all). "Which roles did this instance get" would then be
visible only in the warning line, so the role bits must be carried there: one log line says
everything.

## `ExtensionOwner::set_setup_sample_rate`

Capture's segment capacity is derived from the same rate (a segment is 8 **seconds**, not
80,000 frames). It is forwarded here rather than recorded at each call site: the host's
declared project rate has one source, and two separate recordings would inevitably drift.

## `ExtensionOwner::is_editor_only`

The criterion must be an explicit non-playback role (`role == 2`) and not "no playback
role". An unbound instance has `role == 0`; testing `role != 1` would treat **unbound**
instances as editor-only, so `process` would pass through and the instance that should
output the snapshot would output nothing (the shape of
`process_outputs_the_snapshot_...` in `vst3/audio_boundary_tests`). Only a non-playback role
**explicitly** assigned by the host (`role == 2`) is editor-only.

## `ExtensionOwner::observe_transport`

- The offline-pass check is in this shared method because offline pass blocks are "render
  progress", not playback position, and must not drive the cursor. It is semantics, not
  shell-specific, so both formats treat it identically; putting it at the call site would
  make each format restate it.
- Only realtime may write the position. The three `mode` values are 0=realtime /
  1=prefetch / 2=offline. A prefetch block's position is **where the renderer has got to**,
  which by design leads the playhead (the host computes later buffers ahead). Using it as
  "where you are listening" makes the cursor jump far ahead until the next host sample pulls
  it back. The field symptom was exactly this: normal most of the time, occasionally jumping
  about 1.4 s past the real position and back. It triggers when the host sample happens to
  be stale (source arbitration falls back to the audio reading) and the position written by
  prefetch becomes the fallback value. Offline was already excluded and prefetch must be
  excluded too: both are "render progress", not "playback position".
- The block length is recorded first because it determines the lifetime of the playing bit
  (see `block_playing_ttl_ms`).
- The published position is in the playhead domain, not the fed domain. The UI of an unarmed
  instance is driven by the realtime channel; VEGAS's fed position leads its playhead by a
  warm-up window, and without subtracting the correction the cursor would lead the host the
  whole time (the reported "about 0.6 s to the right"). Seek settlement (`settle_seek`)
  also uses the corrected value, since the seek target is something the user clicked in the
  playhead domain. Hosts without such a window have a constant 0 correction.
- No position is written on insufficient evidence: during PendingAbsolute the host reports
  an absolute-domain pre-roll (60.000 s in the field). Writing it is the visible cursor jump;
  only freeze.
- Prefetch only casts the "playing or not" vote: its position is render progress (about
  1 to 1.5 s ahead of the playhead) but its kPlaying bit has the same source as realtime
  blocks. Splitting the two gives an editor instance in ARA shape a trustworthy playing bit;
  its audio blocks are always zero, and host sampling exists only in hosts such as REAPER.

## `ExtensionOwner::editor_session`

Why Capture takes another branch: without ARA from the host `editor_document()` always
fails (the `ARA_NOT_BOUND` semantics), while the Capture editing UI **must** work; otherwise
"record, then let the plugin process it" cannot happen (the user could not change pitch, so
there would be nothing to process). Both branches produce the same type, so command
dispatch, history, parameters and analysis are all shared.

Why a session is also served while the shape is not yet settled: the shape only settles
`ARA_BINDING_GRACE` (5 s) after `setActive`, and **the moment the window opens is always
earlier**. Refusing service then would mean "non-ARA hosts can never open the UI": the
liveness probe gets `ARA_NOT_BOUND` (terminal), the whole page is replaced by "plugin
session unavailable", and it is unrecoverable. An instance that never bound ARA has only
one path that can serve the UI (the Capture session), so this does not branch on shape.
Once the host really binds ARA, `is_bound()` is true and the document's session is used.

Bound then closed is a real "session ended" and must be reported as an error, not silently
turned into Capture.

## `ExtensionOwner::capture_session`

Held apart from the ARA session. An ARA session is unique per **document** (several
instances on a document share one actor so views of the same document see the same edits).
A Capture instance is on no document, so "one per instance" is the granularity isomorphic to
ARA (Capture plan section 5.1 item 3: two instances on the same document must be able to
work independently).

Redelivery of pending edits happens here because `setState` may precede session creation
(the user never opened a window). It is taken and cleared, so idempotent; failure is only
logged since an unreadable save must not prevent the UI from opening.

## `ExtensionOwner::capture_session_if_initialized`

`getState` must use this: saving happens on the host main thread, and creating a session
spins up the actor thread, scans the temp directory and initializes model resources. When
the user never opened a window, "no curve to save" is the correct conclusion and costs no
session.

## `ExtensionOwner::request_capture_reload`

Why not do it directly in the command: `capture_*` commands run on the view layer (UI
thread), but loading reads the capture store and materializes the analysis copy, which is
file I/O. Only a flag is set here; the session's actor thread loads on its next turn
(a successful load also queues a render).

The raw tape must follow the take **immediately** rather than wait for synthesis: right
after pressing stop the user wants to hear something, and one neural synthesis takes
seconds. It is also the guarantee that the previous take never plays after a take switch
(see the take comparison in `raw_tape_ready`).

## `ExtensionOwner::sync_raw_tape`

Idempotent because it is called from commands (UI thread) and from synthesis preparation
(actor); when the take revision is unchanged it returns immediately instead of copying tens
of MB of PCM again.

The locator must be cleared with the pointer: if kept, the next input stream would be
compared against the **previous material**, producing an offset that is self-consistent but
completely wrong, far worse than no offset.

One publish, two things: the envelope and the samples must be the same generation (see
`anchor_probe::TapeProbe`). `publish_shared` is the only entry that both publishes and
leaves an `Arc` for the locator; `raw_tape()` has already run `compact_mono`, so the
`publish` path that edits the buffer in place is not used.

## `ExtensionOwner::host_fade_axes`

Reads **any** owner: `fade_axes_v2` comes from `GetAppVersion`, which is identical for all
instances in one process, so there is no "this owner has the new axis, that one the old".

## `ExtensionOwner::host_placement`

The generic layer may ask this because it decides four things (which FX chain, which
inventory segment, which take, which capability bits) whose criteria all live in the host
adapter. Without a native extension (ARA-only / Capture) it is always `Unbound`, which means
"back to the behavior before the change", not a "no placement" error.

## `ExtensionOwner::project_history_host`

Non-ARA instances must also reach the host history. The old implementation required a
document on its first line, so plain inserts never had undo and all MIDI write commands were
judged "host MIDI unavailable". A native host has its own project history; the document only
matters for the fallback to "other instances of the same document".

## `ExtensionOwner::capture`

(Previously documented with a note on the editing backend:) the current editing backend is a
first-class value, not `None`: the ARA-only backend can still see, hear, render and adjust
parameters, its only degradation being read-only clip geometry. Collapsing that conclusion
into one backend value lets the frontend and the diagnostics bundle read "which backend am
I, what can I do" directly instead of inferring it from a pile of `Option`s.

## `ExtensionOwner::ui_playhead_offset`

Why capture state also reads it: the capture ranges (`runs` / current position) are booked
in the **fed domain**; tape bookkeeping must be so, because the material's project position
is determined by it. But the red capture band on the timeline and the red bar on the
parameter-editor ruler are **display** and must use the same domain as the host cursor the
user sees (see `StreamBlock::playhead_offset`). Previously only the playhead subtracted this
amount, not the two bands, so in VEGAS the cursor was aligned while the bands were shifted
right by the render lead.

## `ExtensionOwner::host_bypass`

Why this reading saves a whole synthesis: ARA has no bypass concept; when the host bypasses
an FX it simply **stops calling** the playback renderer. The cost of "the user bypassed, the
plugin keeps computing" is therefore pure waste: the neural synthesis result is never used.
The criterion comes from the host's own native API (REAPER's `TrackFX_GetEnabled` family);
other hosts are always `Unknown`, so behavior is as before.

Why it is stored per instance and not on the document: bypass is a property of **this FX**.
An ARA document (project) has many tracks with one instance each, but `DocumentSession` has
one per document. Writing the verdict into that single cell would make "track 1 is bypassed"
and "track 2 is not" overwrite each other: the reading would flip between two values every
round, every flip would invalidate the render input, and every instance would recompute a
whole synthesis every 100 ms (the user sees "infinite rendering"), and bypassing one track
would silence the other as well.

This is "the last definite conclusion", not guaranteed fresh. There are three sampling
points: the view timer (`poll_host_bypass`), model finalization
(`refresh_host_state_for_model`) and the session heartbeat
(`service_host_bypass_samples`), and any of them can fail. A failure does **not** clear the
previous conclusion, otherwise "the user already bypassed" would vanish from the cache and
the next second's gate would open again. Freshness is answered separately by
`fresh_host_bypass`: **it must be used to skip rendering**.

## `ExtensionOwner::fresh_host_bypass`

Why freshness is needed: three kinds of "no answer" looked the same in the old
implementation but have entirely different consequences:

- never read (a freshly bound playback instance, a non-REAPER host): treating it as a veto
  would keep the whole document's gate closed forever, exactly the reported "bypassed but
  still rendering";
- read but expired (after the host switched tracks / projects / unloaded the FX): treating
  it as bypass leaves no sound after the user un-bypasses;
- just failed to read (host busy, `on_host` 250 ms timeout): the same offense as expired.

All return `None`, meaning this vote abstains. The gate reaches a conclusion only when
**someone explicitly says "I can still sound" or "I will not sound"**; with no votes it
returns to the pre-change behavior (render as usual).

## `ExtensionOwner::host_bypass_age`

Why report it: `Unknown` (the host does not provide this API family) and "not sampled for a
long time" (no sampling opportunity was found) are different things that look the same in
the reading. With this age in the diagnostics bundle, "bypassed but still rendering" can be
split into those two causes directly.

Why sampling does not live in `prepare`: `fx_bypass_state` is synchronous only on the **host
thread**; other threads post and wait 250 ms, while `prepare` never runs on the host thread
(it runs on the actor / model thread).

## `ExtensionOwner::host_bypass_sample_age_ms`

Why "milliseconds + sentinel" instead of `Option<Instant>`: sampling is driven by three
channels on three threads, and the session heartbeat must pick "the instance most in need of
resampling"; taking a lock just to read a timestamp is unnecessary, and the value only needs
to be monotonic and comparable.

## `ExtensionOwner::poll_host_bypass`

The UI timer path does not use the enumeration throttle (see `host_bypass` and
`host_bypass_sample_ms`): enumeration backs off to seconds, but bypass must be seen within
about one tick.

## `ExtensionOwner::refresh_host_bypass_cache`

Why it is separate from `sample_host_bypass`: document-level invalidation walks all owners
and asks them to requeue, and whether requeueing really happens depends on **each** owner's
cached bypass reading. If the cache were still stale at that moment, a playback instance
would return early on "I am bypassed", leaving no sound after the user un-bypasses. So the
invalidation path must refresh the cache first, then notify the requeue.

Why a failed read does not write the cache: see `host_bypass`. One 250 ms timeout is not a
"conclusion"; wiping the previous `bypassed` to `unknown` was one cause of "bypassed but
still rendering".

The encoding has a single source (`FxBypass::encode`): the writer, the reader and the
diagnostics bundle must give the same conclusion for the same byte, otherwise "bypassed but
still rendering" would have two contradicting answers on the two sides.

### The transition warning

The log line is rate limited, so at most one line is written in steady state; it matters
because with only `log::info!` lines hidden at a low verbosity, a user could bypass the FX
while the plugin kept synthesizing and the log held no trace that the feature existed (the
last round's change could not be verified for exactly this reason).

Why bucket by "playback" / "editor" instead of one shared key: the number of playback
instances is decided by the host (REAPER has one per item), and the limiter buckets **by
key**. With one shared key the first instance's line pushes all others into `[throttled]`,
so the log only contains the editor instance's voice and "the playback instance never read
the bypass" is silently hidden; that is exactly where that investigation got stuck. Two
buckets keep "which kind of instance is speaking" and do not grow with the instance count.

Why the evidence is written with the verdict: the verdict alone proves nothing.
`active -> bypassed` could be the user clicking bypass, or us treating a non-existent
reading as fact (the entire evidence of the take-FX silence was "whole-chain master switch
read 0"). Four facts (matched/total count, enabled count, offline count, whole-chain switch)
separate those two cases, and a line is written only when the verdict changes.

## `ExtensionOwner::sample_host_bypass`

Only the `bypassed -> active` transition touches the render input. The directions are
asymmetric and so are the costs:

- **Leaving bypass**: the host will come for audio immediately, while the snapshot may sit at
  the version from during bypass (or never have been computed), so the render input must be
  invalidated **and** the skipped edit requeued. Without the requeue, if the user touches
  nothing after un-bypassing, no new audio ever appears.
- **Entering bypass**: the in-flight synthesis is no longer wanted; dropping the queue is
  enough. The render input must **not** be invalidated: invalidation walks **all** owners
  and makes **other tracks** recompute a whole synthesis for a bypass unrelated to them.
- **`unknown -> active`**: `Unknown` means "render as usual", and the published snapshot does
  not contradict that, so nothing to do. This matters: a temporary read failure (`found ==
  0`) makes the reading oscillate between `unknown` and `active`; counting that as a
  transition would turn one host hiccup into a full recompute every tick ("infinite
  rendering").

## `ExtensionOwner::renders`

Why `renders_playback()` cannot simply be changed: its meaning is "this document's playback
is rendered by this instance", used by `report_playback_ownership` and diagnostics to
answer "does anyone still render on the document". A Capture instance is **on no ARA
document**, and counting it would make those two places believe the document has a playback
instance. This separate "should it output audio" criterion is used only at render admission.

Why "has material" is sufficient evidence: material has one production path: `capture_start`
(explicitly rejected when ARA is bound, see `capture/commands.rs`) or component state
restore (a bound instance takes the branch above). So "unbound + has material" can only be
Capture.

Why `mode()` alone is not enough: shape detection used to depend entirely on the editor
window's 20 ms timer (`note_editor_tick`) and the 5-second grace after `setActive`. When the
host uses the plugin as a plain insert the user may **never open a window**, so `mode()` is
`Undetermined` forever, this is always false, no snapshot is ever published, and recording
and the UI work normally while **playback is entirely silent**. Material is earlier and
harder evidence than the clock: if it exists, the instance is recording the host.

## `BypassAction` and `bypass_action`

Why a return value instead of an inline `if`: this is the only criterion on the bypass
chain that moves **render scheduling**, and misjudging either direction is costly:

- counting `unknown -> active` as a transition means a temporary host read failure
  (`found == 0`) makes the reading jitter between `unknown` and `active`, each jitter
  invalidates the render input, and **every instance recomputes a whole synthesis every
  tick** (the user sees "infinite rendering");
- missing `bypassed -> active` means no new audio ever appears after un-bypassing.

So it must be assertable value by value instead of trusted by reading the code once.

Only "definite bypassed to definite active" is a transition: `unknown -> active` just means
"we can read it again", and `Unknown` already means "render as usual"; the published snapshot
does not contradict that.

## Test `only_a_real_un_bypass_touches_the_render_input`

Why it must be a unit test: judging too wide means a full recompute whenever the reading
flickers ("infinite rendering"); judging too narrow means no new audio after un-bypass.
Both directions are directly user-visible faults.
