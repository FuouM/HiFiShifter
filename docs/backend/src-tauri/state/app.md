# app.rs

Source: `backend/src-tauri/src/state/app.rs`

`AppState`: the **runtime container** of the timeline state.

## Why it is a separate file

It holds the Tauri handles (`app_handle` / `events`), the device-layer handle (`audio_engine`),
process-level state of the waveform cache and render cache, and the recording session. **None of
these** is part of the timeline data model: the model (`model.rs`) moves into
`hifishifter-kernel`, and the kernel knows neither Tauri nor audio devices.

## Why this is what moved out

Measured: the dependency closure starting at `mixdown` pulled in `project` / `notebook_assets` /
`hfspeaks_v2` / `temp_manager` / `media` / `recording` (43 modules / 2.57 MB) because of `state`,
and the root cause was this file referencing them. After cutting it out, the kernel closure became
measurable for the first time.

## `AppState::set_notes_markdown`

Merge rule (structural, independent of time): when the key of the history frontier step is "edit
notes", the write **merges into that step**: no new checkpoint, only
`ProjectState.notes_markdown` is updated. The snapshot of this step (timeline + notes) is filled
with the live state by the existing lazy-fill mechanism at the next checkpoint / jump; undoing to
the step before it restores the state before the whole edit began.

The step only settles when **another operation intervenes** (editing, parameters, import: any path
that calls `push_checkpoint`) or a **history jump** leaves the frontier; later notes input starts a
new step.

Why no time window: an early implementation used a 700 ms frontend idle timeout plus blur to "close"
a step. Any pause over the threshold (thinking, reading, switching windows to look something up)
cut a new step, and a long editing session could produce dozens or hundreds of "edit notes"
records. Those could neither be undone back to the pre-edit state nor avoided pushing the real
editing / parameter history out of the `MAX_UNDO_HISTORY` limit. Structural merging ignores time
entirely: continuous notes writes = one step, interrupted by another operation = a new step. This
matches gesture-type operations such as "drag a parameter line" and needs no frontend/backend
negotiation of any open/close window timing (the frontend only sends text).

Notes are not on the timeline, so this step triggers **no** invalidation of the audio / synthesis
layer.

## `AppState::timeline_payload`

The version is the frontend's **only** basis for out-of-order arbitration. Any payload that omits
`revision` would be treated by the frontend as an "old backend" and take the compatibility
branch, which falls back to the old single-slot requestId flaw (different actions invalidating
each other). Rather than remembering to fill it in every command, building a payload has exactly
one path.

Calling convention: the caller **must** already hold the `self.timeline` lock and pass `&*guard`.
That way "increment the version" and "read the timeline state" happen in one lock, and the version
order of any two payloads equals the order of the states they describe.

## `AppState::next_payload_revision`

Exposed separately because `get_timeline_state_lite` uses `to_payload_lite()`, which is also a
payload that "may overwrite frontend state" and must carry a version. Sharing one counter between
the two payload paths keeps the sequence numbers the frontend sees monotonic. The frontend still
polls the full payload; the lite path is kept for the slim entry, and switching later would need no
frontend change.

## `AppState::payload_revision` vs `timeline_version`

The two are strictly distinct (their motives differ and mixing them breaks both):

- `timeline_version` answers "did the timeline **content** change", used for save-race detection
  (`commands/project.rs`) and background-render invalidation (`commands/playback.rs`). It **must**
  only increase on content changes, or every poll would abort a running background render.
- `payload_revision` answers "is this payload **newer or older than the one in hand**" and only
  serves the frontend's out-of-order reply arbitration (see `TimelineStatePayload::revision`). It
  increments per read, so "increment + read state" inside the lock is an atomic pair: a payload
  built earlier necessarily has the smaller version, whether or not the content changed.

## `unversioned_timeline_payload`

Why not reuse `AppState::timeline_payload`: a synthetic payload describes something that is **not**
the current timeline (a typical example: `import_audio_bytes_error` returns an empty timeline plus
`ok = false`). Stamping it with the "latest version" would let it **beat the real state** in any
frontend logic that compares versions, and an empty timeline would wipe the user's project to
blank. Without a version the frontend can only judge by `ok`, which is exactly the semantics of
such payloads.

## `AppState::transport_lock`

Tauri sync commands run concurrently on a blocking thread pool, and `set_transport` /
`play_original` / `stop_audio` / `get_playback_state` have no ordering guarantee among themselves.
With quick consecutive play / pause / stop, out-of-order execution lets stop kill the
just-started playback, or interleave with play's read-modify of `timeline.playhead_sec`, and the
frontend ends up in a split state where "the engine has actually stopped but polling still
advances the cursor" (one root cause of playback cursor jumps). Running the four transport
commands totally ordered under one lock makes the user's click order (the frontend awaits one by
one) the backend execution order, and the state machine has no interleaved states. The heaviest
work under the lock is `play_original`'s metronome click-table rebuild (milliseconds), so the lock
overhead of the 30 Hz `get_playback_state` is negligible; the render thread derived by
`play_original` neither holds nor needs this lock. It is a leaf lock: take it before the
timeline, never the reverse.

## `AppState::import_session`

The process is the natural boundary for "a home for imports of an unsaved project": several
import batches within one process go into one session directory; after a restart, old sessions are
reclaimed on a 7-day limit (see `media_paths::prune_unsaved_sessions`).

## `AppState::current_project_path`

The destination of imported material depends on "whether the project is saved" (see
`hifishifter_kernel::media_paths`). Letting every call site lock `project` itself would scatter
this decision and stretch the lock hold time into the command bodies.

## `AppState::get_or_compute_waveform_peaks_v2`

Inflight dedup: the old code did a `contains` check, released the lock, and let the RAII guard
re-lock and insert; between check and acquire two threads could both pass the check and each
compute the same file fully (duplicate decoding, progress events and disk writes). The return
value of `HashSet::insert` picks the unique winner atomically in one critical section, so "I am
the computer" is decided by it.

Why the wait has a timeout: the RAII guard only covers panics. If the computing thread **hangs**
(neither panics nor returns) in a decoder library or on a network drive, a `wait_while` without a
timeout would hang every later request for that file forever. After the timeout this thread takes
over and recomputes: better a duplicate computation than a permanent hang.

The RAII computer marker is inserted into inflight on construction and removed on Drop (including
panic unwinding), waking all waiters. The earlier hand-written insert/remove left the marker
behind forever if a panic happened during computation or writing, and every later request for the
file hung in an untimed condvar wait.

## `AppState::begin_undo_group`

`begin` / `end` are two independent IPCs. If the frontend throws between them, `end` is missed,
suppress stays true and all edits in between have no undo checkpoint. The defensive reopen below
self-heals, but if the self-healing were silent such a defect would stay invisible forever, so a
warning is logged. An `end` without `begin` (duplicate frontend closing / replayed packet) is
harmless but means the pairing logic has a problem.

## `AppState::set_history_position`

Notes: restoring the target record's snapshot also restores the notes content it recorded
(`HistoryRecord.notes_markdown` is filled lazily when leaving each step). An early implementation
overwrote the frontend with the backend's "current value" on every undo, so "with notes content,
undo of any operation clears the notes"; with each step recording its own, undo/redo across a notes
edit returns to that step's content correctly.

Selection (only "edge stretch" steps have it): the same pattern as notes: the record that
remembers it is responsible for carrying it back, and the frontend applies it blindly. `None`
means the step is unrelated to the selection and the frontend must not change the selection.

A restored snapshot may change a clip's active take: the hnsep separation cache key contains only
`clip_id` + sample rate + sample count, so equal-length Takes would hit each other's harmonic/noise
stems (breath-path crosstalk). Undo/redo is a low-frequency operation, so clearing it wholesale is
consistent with the invalidation strategy of the `set_clip_active_take` command path.
