# routing.rs

Source: `backend/hifishifter-plugin/src/editor/routing.rs`

Associates plugin instances with editor views through real VST3 connection messages. Only live
tokens registered by this process are accepted; the last track is never guessed.

## `links`

The host-side periodic work (clock sampling, host Undo wrap-up, `setDirty` flushing) must run on the
host main thread, and it needs a set of `EditorLink`s. In the standalone process form (case B) the
caller has no client state (that is the `Rc<RefCell<...>>` of the GTK thread and cannot cross
threads). The table holds `Weak` only: registration and reclaiming are done by `EditorLink` itself,
so no dangling reference remains.

## `live_owners`

A link only yields an owner after the editor view is built and the frontend has bound the lease,
while the host-side periodic work only needs owners. Relying on links alone would produce "the
heartbeat runs but visits no owner": the sampling rate falls to the few command-driven samples and
host readings go stale repeatedly.

Closed instances are dropped because an `Arc` may still hold them briefly (the host is destroying
them) but they can serve no command. Counting them as the sole live instance would aim the fallback
binding at a corpse and make the heartbeat sample a closed clock.

## `choose_leader` and `live_document_leaders`

"Who is the leader" is the single criterion for the whole heartbeat convergence and must be
assertable value by value; otherwise the next change would only show up on a real 53-instance
project.

Why the lane layer must exist: REAPER builds one instance per playback region (the reference project
has 52 playback instances plus 1 editor, 53 in all), and the criterion "the view timer just
recovered from a long interval" is per instance. With 53 instances polled round-robin, the gap
between two visits of one instance is about 510 ms, just over the 500 ms recovery threshold, so
every visit judged "foreground recovered" and cleared the document-level sampling time and fully
enumerated the host project. That is not "the user switched foreground 100 times" but the polling
beat of 53 instances taken for 53 recoveries.

Leader choice order (earlier wins):

1. `view_attached`: the host really built an `IPlugView` for it (the REAPER editor instance, the
   single Cubase instance).
2. `is_non_playback`: the fallback when there is no view (a background-loaded project).
3. The first in the group.

## `links_of_document`

`setDirty` is a component-level declaration: the host marks the whole project dirty when it gets it.
In a multi-project window, marking an instance of another project would show "save changes?" on a
project the user did not touch. Flushing ([`flush_all_dirty`]) has no such problem: it only flushes
links that were already marked, and those marks come from their own documents.

## `mark_document_dirty`

By document and not by view: which link `setDirty` lands on does not matter (the host accounts by
project), but it must land on the one that our flush reaches. The old implementation marked by
`view.route` while flushing went through `live_links()`; the two lists coincide only when the view
happened to be registered, and that coupling was cause A of symptom two. Marking and flushing now
take the same table, so the coincidence is structural.

## `flush_all_dirty`

Why "all" and not "this document's": flushing is idempotent (`dirty.swap(false)`), costs one atomic
read plus possibly one vtbl call, and happens only when a block closes (once per gesture). Filtering
by document costs an extra owner resolution to save a few idle iterations, and would make "marked
but not flushed" possible again (two lists once more). Only tests use it now: production declares
one per document and the heartbeat flushes link by link (see `mark_leader_dirty`); closing a block is
no longer a flush point.

## `mark_leader_dirty`

One link is enough: the meaning of `IComponentHandler2::setDirty` is "this component changed" and
the host accounts by project, so it does not matter which link carries it. The old implementation
sent one to all 105 links (`force_all_dirty`), 105 COM calls per gesture, which bought nothing
(`[undo] snapshot scope=document` had 0 lines in the field). The first link is picked because it
only needs "one live link registered for the heartbeat"; the choice itself must not introduce an
owner resolution, so it does not filter by "is the view attached".

## `RouteOrigin`

The two origins are both "usable" for the user but opposite for diagnostics: handshake success
means a complete host VST3 implementation, fallback success means the host skipped
`IConnectionPoint` (or rejected our message). Mixed into one "bound" boolean, a report could no
longer tell "the host changed" from "we degraded".

`Direct` is not a third kind of guess: the first two answer "which one to connect when the host did
not tell us", while this one has no unknown at all: the shell holds the instance pointer and the
mapping is fixed at creation. Recording it as fallback would show diagnostics an ambiguity that does
not exist and make CLAP views in multi-instance hosts get refused.

## `Binding::ever_bound`

"Not connected yet" and "disconnected after being bound" were the same sentence in the old
implementation ("FX editor not connected to its processor yet"), while the frontend treats them
oppositely: the former is a normal intermediate state in the start-up window and must keep waiting;
the latter means this session is over (the processor was destroyed or the host swapped the
component) and asking ten thousand more times will not help. The last log line of a field session
(REAPER 7.8.5, 2026-12-01 01:41:12) was this sentence, with polling continuing after close. With
this bit the same question after a disconnect answers `FX processor closed` (terminal code 2) and the
frontend stops polling.

## `EditorLink`

`dirty_logged`: `flush_dirty` hangs on the 20 ms host tick, so once the project is dirty it calls
`setDirty` dozens of times in a row. A line at Info for each success would turn the log into a
metronome (the field showed 50 lines per second of `setDirty result=0`). Yet "can this link mark the
project dirty at all" must stay answerable, so only the first success per view is logged, and
failures are rate limited.

`lease`: `RouteLease::new` only registers the token in the process table, the entry being `Weak`;
as soon as the lease drops, `owner()` cannot find the token. CLAP has no component object to keep it,
so the link holds it and lives and dies with it.

`register_heartbeat` is public because the two shells each register where they create their
controller/link (VST3 `EditController::new`, CLAP `EditorLink::for_owner`).

## `set_component_handler`

Public because CLAP has no matching host interface; only `hifishifter-vst3` calls it.

`platform_iid`: the host compares IIDs by its own byte convention (Windows COM/GUID, Linux/macOS
big-endian words). With a hard-coded COM layout this query always failed on Linux, so `setDirty` was
never called and the host did not prompt to save when the user closed the window after editing.

The log only on change: REAPER has 53 instances and each passes here when the host sets the handler;
repeating the same `available=false` 53 times in steady state answers nothing, while the moment it
changes (the host replaces the handler or revokes the reference) is the fact worth seeing.
`available=false` is a warning because without `IComponentHandler2` there is no `setDirty`, and its
only symptom is "the user edited the project and the host does not prompt to save when closing the
window", a data loss risk rather than an ordinary reading; `available=true` is the normal case and
stays at Info.

## `flush_dirty` / `declare_dirty`

`flush_dirty` returns a boolean because the block-close path must answer "does this undo point
contain our state at all"; a reading that only says "I called the function" is useless, the cases
"was not dirty" and "really told the host" must be separated.

`declare_dirty` is unconditional because `setDirty` is an event, not a level: the host marks the
project dirty when it receives it and fetches the component state again at the next save/undo
point. The 20 ms heartbeat may have flushed it dozens of times during a gesture, so when the block is
really closing (`Undo_EndBlock2`) `dirty` is long false and that undo point contains no state of ours.
The 16 field lines `block closed: nothing to flush` had this shape.

Success is logged only once: during a dirty project this path runs every 20 ms, so a log per call
would be a metronome. A failure must leave evidence and be rate limited: a failed `setDirty` means
"the host will not prompt to save after the user edited and closed".

## `EditorLink::for_owner`

VST3 links are built by the host `IConnectionPoint` handshake or the "sole live instance" fallback;
a CLAP instance knows its ownership at creation (`clap_plugin_t` is the instance), has no message
channel to shake hands over and does not need to guess. Direct writes this unique mapping as an
explicit fact: sending CLAP down the fallback would deny service in multi-instance hosts and record
`origin` as fallback (an ambiguity that does not exist).

Why direct links register for the heartbeat too: `live_links()` is the only list of "wrap-up work on
the host main thread" (`host_heartbeat` then `host_tick`: private state notification, host Undo
wrap-up, `setDirty` flushing). VST3 links register in `EditController::new`; the CLAP direct link
missed this step, so that work only happened on VST3 and the same editor window got different
wrap-up timing in the two shells.

## `note_route_failure`

Only the first reason is kept: the caller is the 20 ms view timer, later failure reasons are almost
always "the same one", and overwriting the original scene would only blur diagnostics.

## `FallbackError`

An enum rather than a string: the upper layer decides "keep waiting" from it (`Ambiguous` is final,
waiting longer will not change it), and substring matching on strings is a forbidden way of
classifying errors in this repo.

## `bind_sole_owner`

Why it is not "guess the last instance": the criterion is "exactly one live owner in the process",
where the mapping is unique and no guess. More than one is refused with a readable reason: better the
user sees a clear sentence than mixing the edits of two instances (curves of track A written into
track B).

Why binding to the "sole" one is safe: after `EditorLink::bind`, `owner()` re-validates that the
owner is not closed and `authorize` re-validates the document identity; with several instances we do
not bind at all, which behaves exactly as without this fallback.

`sole_token` is a pure function because the live decision depends on the process-level owner table,
which is shared in tests and cannot safely be built to be "exactly one"; making "how many candidates
count as unique" a pure function pins the conclusions for 0 / 1 / N deterministically.

## Tests

`the_fallback_binds_only_when_exactly_one_instance_is_alive`: the safety of the fallback rests on
"only one candidate". Degrading to "take the last" would mix the edits of two tracks in
multi-instance hosts, the hardest kind of data corruption to attribute, from a harmless-looking
convenience branch.

`a_direct_link_binds_only_its_own_owner`: the whole value of the direct link is "the mapping between
instance and view is known at creation". If it degraded to guessing from the process table, edits of
two tracks would mix in multi-instance hosts, and the symptom would appear only in some project of
some host.

`a_link_that_was_bound_reports_the_processor_closed_after_a_disconnect`: the two sentences are
opposite treatments in the frontend: "FX editor not connected to its processor yet" is a normal
intermediate state in the start-up window (keep waiting), "FX processor closed" is terminal
(protocol code 2) and makes the frontend stop polling permanently. The last log line of the field
session (REAPER 7.8.5, 2026-12-01 01:41:12) was the former, the component was already destroyed and
the UI still asked every 400 ms. Mixing them up brings back the "terminal error answered 19,056
times" defect in another shape.

`a_direct_link_is_registered_for_host_heartbeats`: `live_links()` is the only list of host
main-thread wrap-up work (private state notification, host Undo wrap-up, `setDirty` flushing). VST3
links register at controller construction; the CLAP direct link once missed that, so that work only
happened on VST3.

`closing_a_block_no_longer_declares_dirty_for_the_whole_project`: the old behaviour sent
`setDirty` to every link in `live_links()` before `Undo_EndBlock2` (field readings
`re-declared dirty on 105/105 link(s)`, `flushed=42/105`). It wanted the host to write our component
state into the undo point when the block closes, and measurement showed 0 `getState` calls
(`[undo] snapshot scope=document` had no line and `[ara] graph: ... archive=1/0`); 105 COM calls
bought no data. Now closing a block does two things only: keep an authoritative snapshot (the
plugin keeps the curves itself) and call `Undo_EndBlock2`. The project dirty flag is declared once
by `DocumentSession::note_project_dirty()` after publishing and flushed by the 20 ms heartbeat. The
test must exist because dropping `setDirty` is the only change that removes one host call; if it is
quietly added back, the 105 COM calls return and the symptom (no curves in the undo point) does not
improve at all.

`closing_a_block_off_the_host_thread_closes_it_when_the_queue_drains`: `Undo_EndBlock2` can only be
called on the host thread, yet the block is really closed on the receipt thread (when the last
request returns). `HostUndoBlock::drop` queues the end request; if only the host-thread branch of
`close_block` could close a block, the block on this path would stay open forever and the host's
next undo would merge all later edits into one step.

`flushing_every_dirty_link_covers_all_of_them`: marking and flushing were once two lists
(`view.route` and `live_links()`); as long as they can diverge, "marked but nobody flushes" returns
as sporadic undo failure.

`serialize_dirty`: `live_links()` and `flush_all_dirty()` are process-level tables, and when cases
run in parallel one case's flush clears the link another case just marked (observed as a sporadic
failure of "the queue-draining path must not declare dirty" with the count exactly 1).
