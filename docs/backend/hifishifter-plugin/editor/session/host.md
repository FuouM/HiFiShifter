# host.rs

Source: `backend/hifishifter-plugin/src/editor/session/host.rs`

Host-interaction commands of `EditorSession`: adopting and refreshing the host selection / playhead / clock,
the stall watchdog, capture edit serialization and the host write-back queue. The host boundary discipline (what
may be written back, what is honestly disabled) is in `docs/host-extension-boundary.md`. The methods were moved
mechanically from the giant `impl` block of `session.rs`; semantics are unchanged.

## `EditorSession::host_midi_read_path`

It belongs to the session rather than the snapshot because the kernel's `MidiTakeSnapshot.expression_round_trip`
is a **capability bit**, and the capability bit is decided by the host read path (only `EventTable` allows writing
controllers back). The timeline only stores `MidiTakeData`; the read path only exists on the host inventory's
snapshot, so `get_midi_take` has to come back here and ask once. The ARA form has no such workspace and always
returns `None` (ARA takes are projected by the inventory, with the capability bit staying at the kernel default
Full).

## `EditorSession::host_midi_write_target`

A separate entry because "does this host have a MIDI write port" (capability bit) and "is this take writable" (the
host's own report) are two things; the command layer should only see the verdict and not assemble two criteria.

## `EditorSession::clipboard_midi_payload`

Made a method because the import command on the host UI thread needs to read it; keeping the lock in the session
leaves the command layer with "ask for some bytes", and the critical section never crosses a host callback (see
`check-host-thread-locks`).

## `EditorSession::seed_midi_pitch_source`

It must be seeded synchronously: the host does not store the pitch source; the next inventory projection overwrites
`midi_take` with the host snapshot, and only when the edit table already holds this entry does the projection know
the source is on. The lock covers one `BTreeMap` insert, a short critical section of the same level as `ui_index`.

## `EditorSession::has_live_capture_edits`

Why not look only at `is_loaded`: after `setState` restores and before the actor's first load, the timeline may
already have been written directly by test / restore paths; then the live edits are the authority and must not
fall back to an empty payload because "the load flow has not run yet".

## `EditorSession::serialize_capture_edits` and the stash

Only user content is carried: geometry (clips, the track set) is re-projected from the capture store; when the
material changes the geometry must follow, and storing old geometry back would make clips point at audio that does
not exist (see `editor::capture_edits`). ARA form may call it too: the caller already branches by form, and not
checking the form here keeps "is this user content" with one definition.

`serialize_pending_capture_edits`: curves restored by `setState` are staged first; if the user reopens the project
and saves again without opening the plugin window, `serialize_capture_edits()` would read an empty `self.timeline`
and overwrite the restored curves with defaults.

`stash_serialized_capture_edits`: why only stash and not apply at once: `load_capture_timeline` rebuilds the whole
timeline from the projection; content written into `self.timeline` before it is either overwritten by the rebuild or
fights the `kept` mechanism. Staging and letting the load path overlay everything is the only ordering that loses
nothing.

## `EditorSession::host_write_pending`

Always false for Capture: the host undo stack is a concept of backends with a native extension / ARA write port,
while every Capture write is the session's own. A missing document is no reason either: for ARA "the document is
gone" means the session has ended, while Capture simply has no document.

## `EditorSession::apply_host_selection`

Why override only when "the host's selection changed": the contract of `notifySelection` is "tell the plugin what
the user did in the host and let the plugin adopt it in the most suitable way" (`ARAInterface.h:3646-3655`), **not**
"this is the only correct selection"; the SDK says the plugin may change its internal selection with its own UI at
any time. So the **last adopted** host selection is compared: equal means nothing is touched, and the host repeating
the same selection does not steal back the clip the user just clicked in the plugin. Why the first object: the SDK's
object list is **sorted by importance and the first is focused** (`ARAInterface.h:3685-3689`); a plugin with
single-clip selection only needs the first. Why nothing happens when it cannot be resolved: the selected clip may
**already be destroyed** (the SDK says selection does not affect object lifetime, `:3693-3694`); the right reaction
is to keep the plugin's own selection rather than clear it.

## `EditorSession::refresh_host`

- **T4: failing once must not become failing forever.** `initialized` is only set at the end of a **successful**
  `ensure_loaded`. This function used to return here directly: after the first load failed at cold start this path
  never did anything again and only UI commands kept retrying; once the window closed there was no driver at all.
  The slow retry (1 s) downgrades "failed once" to "temporarily failed": success restores the normal cadence and the
  success path behaves exactly as before.
- **Settle assembly first, then project.** `refresh_ui_geometry` reads the document timeline (the assembly product),
  while assembly is a two-phase "mark + safe point": this round the mark may have just been set and the safe point not
  run. In the opposite order the projection would take the **previous generation's** assembly result and advance the
  presentation revision to the latest, so that generation's change would never be redrawn. `flush_pending_assembly`
  uses `try_transaction` internally: if it cannot get the transaction it leaves things as they are and retries next
  tick.
- **Host musical context.** BPM and time signature both come from the VST3 process context and are read-only host
  authority readings; each takes its lock (not nested) and finally one change notification is merged, because one
  callback triggering two refreshes would make the GUI do the work twice. Why the time signature is written too: only
  BPM was pushed down, while the time signature, although parsed early in the process context of `audio_abi`, was never
  read, so in the plugin the time signature was always the project default and the user could not change it (it belongs
  to the host); reading it at least makes the UI tell the truth.
- **Document-level host musical reading.** The scale points of the Tempo Map need it as the **host axis** (the point at
  position 0 must carry the time signature explicitly and every point needs a BPM; see `DocumentSession::host_meter`).
  The per-view `timeline.bpm` / `project.beats_per_bar` only serve GUI display, while the projection reads this one.
  Why a threshold: the reading comes on every callback; without a threshold float noise would change the projection
  cache key every round, hence `workspace_projection`, and make `ensure_loaded`'s early return invalid, turning into
  "every callback reloads everything".
- Values are clamped like `normalize_tempo_map` so out-of-range host readings never enter project state / the Tempo
  Map.

## `EditorSession::report_stuck_if_needed`

T6: write "stuck" as an attributable readout. The real reason these four classes of symptoms keep recurring is not a
specific bug but that **failure is not attributable**: a dozen paths can silently exit early and leave almost the same
scene. This line turns every early exit into a named number (verdict / region / source / authorization / publish /
failure / session / dirty period), so the next round need not infer from bitmasks and call order. Why here, and rate
limited: `refresh_host` is the actor heartbeat, independent of whether the window is open; rate limiting is done by
`emit_limited_key` (one line per key), so it does not flood.

## `EditorSession::host_clock`

The Capture branch is defined in one place: the owner's `host_clock`. When the session and the owner each write the same
judgment, "which clock does Capture read" has two answers, and it only goes wrong in Capture.

## `EditorSession::transport`

Why Stale falls back to the local cursor: the residue is "the last observation", not "where it is now"; sending it as a
position lets one timeline refresh pull the cursor back to an expired point. The local view cursor is at least where the
user put it (same handling as "no clock").

## `EditorSession::note_transport_stall`

"Cursor stuck" has three causes: the source stopped, the source keeps giving the same value, the frontend did not
consume. They look the same in the log; this line writes **source + age + seek window** directly. Rate limiting is done
by `emit_limited_key`, so in steady state it is at most one line per 10 s.
