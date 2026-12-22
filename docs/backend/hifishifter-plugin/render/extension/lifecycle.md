# lifecycle.rs

Source: `backend/hifishifter-plugin/src/render/extension/lifecycle.rs`

Component lifecycle: the single entry sequence shared by VST3 and CLAP.

## Why the sequence must be shared

The callback names differ (setActive / activate, setProcessing / start_processing, terminate /
destroy) but each means the same thing for the plug-in state machine: on activation, resume a
suspended preview, clear the previous pass's stream geometry and resync; on stop, finish the
processing pass and freeze the host clock; on termination, stop the instance workers.

These sequences used to live only in the VST3 entry, so the CLAP shell lacked a whole group of
state transitions: the same host action (deactivate then activate, stop processing, destroy the
instance) gave different instance state in the two formats, and the symptom showed in only one
(no sound on the second playback, capture not connecting, actor thread surviving instance
destruction). Discipline: shells only say which callback maps to which meaning; the order is
written here, and any new state transition must land in this file.

## `OFFLINE_FIRST_BLOCK_BUDGET`

5 s rather than 15 s: 15 s is the budget of a whole offline preparation round
(`OFFLINE_PREPARE_TIMEOUT`), while this waits only for the time before the first block. Offline
preparation converges in 0.2-1.5 s in a normal export; 5 s is an order of magnitude of margin,
and longer only waits in a session that never converges.

## `setup_processing`

Sample rate and offline preparation share one entry because both are processing conditions the
host declares before `process` (VST3 in `setupProcessing`, CLAP in `activate` and
`clap.render.set`). Recording them in two places drifts: the sample rate selects the snapshot,
the offline intent decides whether rendering is prepared before the first block.

Failure returns `Err` instead of being ignored: an offline-prepare timeout should only degrade
this output to silence, not get the plug-in kicked out of the chain. What to do after failure is
decided by each ABI (VST3 still returns kResultOk, CLAP still true).

The process mode is settled here because `setup_process_mode` answers "realtime or offline" and
has three readers: whether offline preparation requires the user curve (`capture_prepare_job`),
the frozen-preview eligibility (`note_preview_block`), and the offline intent of
`processing_started`. Only VST3 used to write it in `setupProcessing`; CLAP never did, so it was
always 0 and CLAP offline exports published a product without the user curve (the "baked into
the product" failure documented in `capture_render_input`). CLAP has no kPrefetch: realtime is 0
and offline is 2, equal to the VST3 enum.

## `prepare_offline_now`

`setup_processing` / `processing_started` run on the host UI thread. The old implementation
polled up to 15 s (`OFFLINE_PREPARE_TIMEOUT`) there: if synthesis did not converge, the host froze
for 15 s and the export ended as "host not responding". Now it tries once; if not ready it
starts a dedicated finishing thread (`spawn_offline_prepare_worker`) and returns `Err`, the shell
logs per its ABI and continues, and the host export thread runs normally. Readout:
`[capture] offline prepare: ready=... waited_ms=... reason=...` answers both "ready?" and
"did it wait?".

## `spawn_offline_prepare_worker`

A thread rather than "let the host call again": the host never retries `setupProcessing`. After
declaring offline it starts rendering at one to two orders of magnitude faster than realtime;
with nobody continuing, the product is silent. The finishing thread is the only place that
neither freezes the host nor gives up the opportunity.

## `await_offline_first_block`

The wait may exist because it happens only on the offline render thread (`process_mode == 2` /
CLAP render mode), which is neither realtime nor pumping the host message queue; that differs
from "no waiting on a host callback" (`host::in_host_call`).

It must wait because `setup_processing` only schedules one offline preparation and returns (on
the host UI thread; waiting 15 s is an `AppHangB1`, see `prepare_offline_now`). The host starts
rendering immediately and its render thread is far faster than realtime, so the first block
often lands in the window before the snapshot is published. That block used to be written as
zeros and the whole export was silent. Field case (REAPER 7.8.5, 2026-12-01 01:40:39):
`Offline preparation failed after setupProcessing ... offline output will be silent until
preparation succeeds` was followed by an all-zero product.

It waits only once: if still not ready afterwards the round does not converge (no document, host
model not arrived, region assignment still changing). Waiting more would hang the export;
letting later blocks report `RenderOutcome::NotReady` with a readout is more honest than
hanging forever.

The extra host-thread guard exists because the audio thread may in extreme cases be driven
synchronously by the host (some hosts drive an offline pre-roll on the UI thread), and sleeping
the budget there freezes the message pump again. As in `prepare_offline_blocking`, view ticks and
ARA model callbacks are host main threads outside any `HostCallGuard`, so the criterion is "any
host thread".

## `component_activated`

Build identity: every activation should be able to answer which build is running, but only logs a
line when it changes. The log header is written once per process, while hosts can unload and
reload a plug-in in one process or call setActive repeatedly; users reporting "I installed the
new package but behaviour is old" need evidence from the time of the activation. In the field 366
`[build] loaded ...` lines were identical (one per instance in a 53-instance project): they
describe the build, not an event. Edge triggering gives the first activation a line and a real
version change (new package, hot reload) another.

The preview keeps its cursor across deactivation: on reactivation a suspended preview is resumed,
otherwise last round's geometry is cleared (else the first block with the same raw is judged
Resting and output keeps reading the previous take).

WP-6: only register a document-level resync, never enumerate on the host callback. After
background/foreground switches the host may have rebuilt geometry or restored source access, but
bulk paste makes 108 instances each call `setActive`, and a synchronous full track-tree
enumeration each is O(N^2). One resync is registered and merged by the next structural-gate tick.

## `processing_started` / `processing_stopped`

Offline preview has a second entry: some hosts declare offline mode but only start previewing at
processing start. It goes through the same entry as `setup_processing` (try once, no wait, log
failures), also on the host UI thread.

The preview is only suspended on stop: a non-realtime preview may stop processing between every
chunk, and ending the pass would clear cursor and geometry, so the next block would restart from
candidates and look like "only 1 s recorded".

## `plugin_reset`

Must not be a no-op. In `clap/plugin.h`, reset means "clear state that survives across process
calls"; the host calls it between seeks, loop wraps and offline segments. The only cross-block
state here is the session boundary (stream geometry, per-stream position, rung latch, capture
clock); if it is not cleared, the next block is taken as a continuation of the previous pass: the
first block after a seek reads the old snapshot, or capture does not connect. It uses the same
atomic sequence as `processing_stopped`, so it can be called on the audio thread.

## `component_terminated`

It must run before the instance is destroyed: the session actor and the prepare worker both hold
strong references to this owner and exit only when their mailbox thread is closed. Otherwise
every destroyed instance leaks a thread and all memory it holds. VST3 calls the same method in
`terminate`.
