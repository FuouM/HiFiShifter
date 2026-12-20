# store.rs

Source: `backend/hifishifter-capture/src/store.rs`

Capture store: in hosts without ARA, records the audio the host plays into the plugin's own
timeline. It holds session state, take management, render inputs and diagnostic readings.

## What the module solves

VST3 has **no** interface for "hand audio to the plugin" (a search of `pluginterfaces/` for
`capture` / `record` / `freeze` finds nothing). The only path is the input bus of
`process()`, and the only source of project position is `ProcessContext::projectTimeSamples`
(the only time field the SDK marks as always valid). So the whole mechanism of Capture is:

> In the audio callback, write the input-bus samples into the plugin's own timeline at the
> project position of the block start.

The user must make the host play first: a plugin has no way to request playback
(`IComponentHandler` has no play request in any of its three versions).

## Layers

| Layer | File | Responsibility |
|---|---|---|
| Capture | `recorder.rs` | Audio thread: writes fixed-length segments by project position, no allocation, no blocking |
| Projection | `timeline.rs` | Non-audio thread: resolves overlaps, produces `TimelineState` |
| Storage | this file | Session state, take management, render input, diagnostic readings |

## Why material is not `EditState`

`EditState` (`state_channel.rs`) is keyed in the **host item GUID** space, and Capture has no
host items, so this module owns material and takes itself. Parameter curves still use
`EditState`: it only cares that keys are stable, not who issued them, and Capture's keys
(`capture-track`, `capture-clip-{take}-{n}`) are stable.

## `SEGMENT_SECONDS`

8 s, not the host's per-block maximum of 6 s: 6 s is the limit of a **host block**, and a
segment is a **container**. The 2 s margin guarantees that no host, at any block size, fills a
segment and immediately needs the next one.

## `SPARE_BUFFERS`

Not 1: the audio thread needs at least one usable buffer between "seal" and "take next", and
two give the non-audio refill one failure of slack. When none can be taken, capture stops and
records the reason; it never blocks and never allocates.

## `DEFAULT_MAX_DURATION_SEC`

Captured PCM stays resident until the take is discarded. 4 minutes of stereo at 96 kHz is
already 184 MB; without a limit one accidental press could eat the whole process budget.

## `CaptureOptions`

- `max_duration_sec`: `0` is a legal value because "unlimited" is a real user choice (they
  may want to record a whole show), and it must be distinguishable from a typo. Negative and
  non-finite values fall back to the default, only **exactly 0** reads as unlimited. A typo
  must not silently switch the limit off.
- `outside_passthrough`: default pass-through because a 10 s recording must not turn the whole
  track silent. Pass-through keeps "the recorded part was replaced" audible, instead of making
  the user think the plugin swallowed the track.

## `CaptureTake`

- `summary`: no per-take timeline is kept. Projection spans **all takes**, so a single-take
  timeline has no consumer, and together with `sources` (copies of each segment's PCM) it
  would store the PCM twice. Projection and source table are built on demand (`with_projection`
  and `ProjectionCache`).
- `pre_roll_frames`: saved with the take because it describes "from which frame the snapshot
  starts covering". That decision happens during capture and cannot be derived from the
  segments afterwards (leading frames are all zero, indistinguishable from real silence). The
  UI symptom "a click at the start of playback" relates to it: while it is 0, the snapshot's
  coverage start sits at the content start rather than the playback start.

## `MissingCapture`

It is product behaviour, not a diagnostic reading. The sidecar lives in the local cache
directory while the manifest travels with the host project; when the project is copied to
another machine the audio does not follow. Without this structure the UI could only show an
empty timeline plus a log line; with it, it can say "3 segments, 42 s are missing; export the
audio on the original device or capture again".

## `RecordingStatus` / `CaptureSpan`

`CaptureSpan::runs` is a **list** of covered ranges (ascending, disjoint, adjacent ones merged).
`start_frame..end_frame` is a union: when the host seeks to 30 s and keeps recording, the union
is "one continuous 0 s to 33 s stretch" although nothing was recorded in the 30 s in between,
so the band would lie. The list answers "which places did I record"; see
`Recorder::covered_runs`. `Copy` was dropped because of the `Vec`; the type is only used in
status projection, with no hot path, and the compiler lists every by-value use.

## `MaterialSummary`

"Recorded but the timeline is empty" used to be a phenomenon that could not be attributed: the
host gave no position, the input bus is silent, or the host did not play at all. These
numbers separate them: `captured_frames > 0 && clips == 0` can only mean "all silent".

`pre_roll_frames` is lifted here because round 16 fixed the mechanism of "how leading silence
enters a segment", but no reading answered "did it enter at all". The user-reported click within
0.7 s of the start can be bisected by it: 0 means the coverage start dangles (the mechanism
obtained no evidence); non-zero means the evidence was obtained and the problem is downstream
in closing or in coverage boundaries.

### `MaterialSummary::is_silent`

The test is "covered frames are zero", not "clip count is zero". The clip count used to be the
only usable proxy because all-silent ranges were dropped piece by piece. Silence now **stays
inside clips** (see the `timeline.rs` module header), so "has clips" no longer equals "has
sound". The test must answer the latter: it decides whether the UI says "the input bus is
silent" and whether the plugin replaces this track.

## `CaptureStatus`

- `standby`: armed but the host has not played yet: **the wait is for the user to press
  play**, not for material to accumulate. It is kept apart from `state == "recording"` because
  the two waits are entirely different for the user. Merging them into "0.0 s recorded" would
  make standby look like a failure, which is the source of the feedback "pressed record, nothing
  happens".
- `host_ready`: independent of `saw_context` because it is **earlier** evidence: the host
  declares the rate at setup/activate while the first audio block may never arrive (some hosts
  send no block while stopped).
- `stopped_reason`: "it stopped while recording" cannot be attributed by itself: the limit was
  reached, memory did not keep up, or the host changed the sample rate. The remedies differ, so
  the causes are reported separately.

## `CaptureStore`

The store is per plugin instance, not per process: one document may have two instances, one
recording and one playing, and shared state would make them overwrite each other.

`ProjectionCache` caches the whole result: a loop synthesis may copy tens of MB of PCM, the
status bar reads `material_summary` every 250 ms, and render preparation reads timeline,
source table and fingerprints. Rebuilding each separately would run the same synthesis four
times within milliseconds. The material generation (`revision`) is the only invalidation key.

### Fields

- `capture_started`: atomic mirror of `Capture::is_started()`. Output arbitration asks "is it
  really recording" on the **audio thread** (see `ExtensionOwner::capture_output`), but the
  authority sits under the `capture` lock, which the audio thread must not take. The audio
  thread mirrors it itself in `on_block` (it holds the lock there anyway); other writers are
  the non-audio paths `start`/`stop`/`cancel`/`clear`.
- `project_map`: cannot live in `ProjectionCache` because that cache is under a `Mutex` while
  the audio thread reads the map; the map must be an independently published atomic table (see
  `project_map.rs`).
- `material_present`: cannot project on demand because `capture_output()` asks on the audio
  thread (it decides whether this block sounds), and projection takes the takes lock and walks
  all segments, neither of which may happen in an audio callback. So the atomic is maintained at
  the **change points** (promote / delete / clear / restore).
- `revision`: any take change advances it. The active take number cannot serve as the version
  because projection now spans **all takes** (the later recording wins), so deleting an earlier
  take also changes the timeline while the take number does not. A monotonic generation makes
  sure the render version gate and the session reload miss nothing.
- `stream_playing`: cannot share one atomic because `kPrefetch` and `kRealtime` are two
  streams. A prefetch block may carry `kPlaying == 0` and overwrite the `1` just written by the
  realtime stream, so the recording monitor would jitter between "pass-through" and "old
  processed result" in the start window. The panel reads the OR; output arbitration reads the
  **current capture stream**.
- `unsupported_precision`: a separate reading because with `kSample64` the plugin's planes are
  64-bit (same address in a union); it can neither capture nor pass through and the output is
  silent **by design**. This used to exist only in a log line, and it looks like "no sound
  after inserting the plugin and nothing recorded", identical to "the host gave no input". It has
  a user-actionable remedy: switch host processing precision back to 32-bit float.
- `missing_input_reported`: "host gave a position but never any input" is the most likely cause
  of "plugin silent and nothing recorded", and used to appear only as silent readings. The audio
  thread cannot log (file IO), so the non-audio session actor checks it in its heartbeat and
  reports once.
- `last_closed`: an atomic and not a field under a lock because the writer may be the **audio
  thread** (limit reached, spares exhausted and rate change are all noticed there first), and
  the audio thread must not take a lock contended with the UI. A u8 code is the only shape that
  is both audio-thread writable and UI readable.
- `bypass` (T19): when a non-audio thread holds `capture` (refill / seal / UI reading), the
  audio thread's `try_lock` fails. The old implementation dropped the block: `expected_next`
  no longer matched, the projection left a hole in the snapshot, and playback at that point
  was "music disappears, then hard restart", a click. The slots are a fixed array rather than a
  `Vec` because the audio thread writes into them and `audio_boundary_tests` pins "no allocation
  on the audio thread" with a counter; the slots are prepared once at instance creation and
  only their contents are rewritten at run time.

## `BYPASS_SLOTS`

One lock contention usually lasts a few milliseconds (refill / seal / one UI reading) and audio
blocks are millisecond-sized, so 4 blocks cover one full non-audio critical section. More would
only hide "cannot keep up" for longer: when full, drop and expose the drop counter.

## `DeferredBlock`

It must be a copy because `InputBlock` borrows the host's process buffer, which the next
`process` overwrites. Parking across blocks needs a copy; the copy happens on the audio thread,
so the planes are **preallocated** (see `BypassSlots`) and only `copy_from_slice` is used.

## `BypassSlots`

- `free_index` returns an index, not `&mut`: after claiming the slot, `defer_block` still pops
  planes from the reuse pool (also borrowing `self` mutably); a reference would keep two mutable
  borrows alive at once. The index is safe to re-fetch under the lock and a linear search over
  N = 4 costs nothing.
- `pop_spare_planes` is the key to zero audio-thread allocation: pool plane capacity usually
  equals the block length exactly; only an empty pool (first contention of the round) returns
  empty `Vec`s for the caller to allocate once.
- `drain_into` orders by **block start ascending** because blocks may come and go in different
  contention windows, and the capture write criterion (`expected_next`) wants project order,
  otherwise contiguous audio is judged a Gap. Only slots are taken, never the reuse pool: the
  blocks in `spare` are **already replayed**, and handing them to the replay loop again would
  redeliver up to 4 stale blocks per audio block. The old implementation did exactly that
  (`drain_ordered` did `mem::take(spare)` first); the recorder's overwrite criterion hid it, but
  `blocks_replayed` stayed inflated and each block wasted CPU. It writes into a caller-provided
  fixed array because it runs on the audio thread and a returned `Vec` would allocate.

## `content_fingerprint_of_take`

Separate from `content_id`: `content_id` is "what this material is called" (the source key of
this projection), the fingerprint is "what this PCM is" (the analysis cache key). A synthesized
source has no sidecar hash, so the projection computes it from the planes after synthesis; a
plain source uses the one already computed at promote.

## `CaptureStore::is_recording` and friends

`is_recording` is "armed and the host has started playing". `or host_playing` is needed
because `capture_started` is set by the audio thread in `on_block`, and output arbitration
happens **later in the same callback** (`capture_observe` first, `capture_stage` after), so
they are in step; but "the host is playing" is a stronger and earlier fact. While it plays we
must treat output as "recording", otherwise the output would be written into the input buffer
(in-place hosts) and recorded by the next block.

"Recorded but not stopped" does not get stuck here: `stop()` / `cancel()` / `clear()` all clear
`armed`, and when capture stops itself `on_block` clears it too (the `Stopped` branch). So the
state "recorded but still armed" does not exist; it was the suspect behind "processed result
overridden by pass-through" and was measured not to hold.

It carries `#[cfg(test)]` because production always goes through `is_recording_with_evidence`
(which has this block's evidence and can tell "stopped" from "first block of playback"); the thin
wrapper without evidence is only used by tests for simple "armed and playing flag only"
scenarios.

The flow of the first block (`flow == true && had_previous == false`) is not recording
evidence: it only says this is the first block of the stream. Treating it as start of playback
would let the first block of a host that is still pinned at the cursor after arming pass through
once.

`host_playing` is an OR because a prefetch `kPlaying == 0` must not knock the panel back to
"not playing" while the realtime stream says 1. `capture_stream_playing` cannot be an OR too:
after stopping, prefetch may leave a stale 1; an OR would keep `is_recording` true forever, and
the user would only ever hear pass-through, never the processed result. Offline is a separate
export run and not "playing now"; counting it would keep the panel on "playing" after the export
ends.

## `revision`, `latest_take`, `has_material`

- `revision` is a separate accessor because the render path uses it as a version gate:
  `prepare()` is driven by a UI timer every 20 ms and one synthesis takes several seconds. The
  reading must **not take the takes lock**, which is held during synthesis, while the version
  gate has to ask exactly before that.
- `latest_take` is derived. The "active take" used to be a stored field the user could switch,
  and it decided what was rendered, so re-recording one phrase replaced the whole timeline.
  Now projection takes all takes and "the latest recording" is just the largest take number; it
  needs (and should have) no separate mutable state.
- `has_material` is "any take" because projection spans all takes, so any recording may
  contribute content.
- `refresh_material_present`: "has clips" is not equivalent to "has material". Projection trims
  parts that are **entirely silent** (the `is_silent` branch of `timeline::project`), so a
  fully silent recording (e.g. the host does not send this track's audio into the plugin) gets
  `clips == 0`. The user did record some time; counting it as "no material" would make output
  arbitration skip `Raw` and fall to host pass-through, **which sounds like sound**, so "my edit
  has no effect" becomes harder to notice. Existence is answered by "is there a take".

## `with_projection` / `with_projection_cache`

A closure rather than a `Vec<ProjectionTake>` is handed out because segments are tens of MB of
PCM and projection must not clone them, while "borrowing" requires the takes lock to stay alive
during projection. A closure is the only shape that expresses both: the input's lifetime is
locked inside the call and cannot escape.

`with_projection_cache` does not call back under the lock: `build_projection_cache` takes the
`takes` lock, and the cache lock is held only for the instant of reading/writing, to avoid
"cache then takes" crossing "takes then cache".

`build_projection_cache` reads the revision **before** taking the takes lock: delete/restore
advance the revision after releasing the takes lock, and reading it after building could stamp
an "old snapshot" as the "new revision" so the cache keeps hitting old content forever. Reading
first only costs an occasional extra rebuild, which is the safe direction. The map and the
projection are published together because both derive from `resolved_pieces`; published apart,
there would be a window where the snapshot is the new generation and the map the old one, and
read positions in that window are exactly wrong.

## `note_project_rate`

It also sets `host_ready`: it is the **first** evidence that the host really runs this
instance, and it arrives earlier than the first audio block. While stopped, some hosts (REAPER's
CLAP path) send no block at all; deciding `canCapture` only by "position seen" would leave the
record button grey until the user did something, which is exactly the shape of the "currently
unavailable" bug report.

## `set_options`

Clamping happens here and not by trusting the caller: the limit sets memory use and the
segment length sets latency, and neither should become 0 or 1e9 through one frontend typo.

The limit needs its own branch because `0` is the "unlimited" sentinel (see `CaptureOptions`),
while a typo (negative, non-finite) must fall back to a value that **records normally**; the two
cannot share one `clamp`. The fallback used to be 1.0 s: one frontend typo cut the limit to 1 s,
and the symptom "capture stops by itself at 1 s" is identical to the host only playing 1 s, very
hard to tell apart. It now falls back to the product default (600 s), which neither inflates
memory use nor fakes a very short limit.

Each field is an independent atomic write; the audio thread may see a transient mix of the old
limit and the new segment length, but every item is in its legal range and none of them can pair
with another into an allocation explosion.

## `start`

It now only enters "standby". Pressing record does not produce material at once: the first frame
of material is decided by the **host starting playback** (see the header of `recorder.rs`), so
the natural order "record first, play second" costs nothing, which was the user feedback "must
play before recording".

- Bypass blocks left by the previous recording are discarded first (see `discard_bypass`).
- Pressing record again is **not** an idempotent no-op: when the previous take has already
  written material it must be finished/promoted before a new take starts, otherwise the new
  pass is written into the same segment and sounds like an extension of the previous pass. Only
  pure standby (nothing played yet) may reset idempotently.
- The limit is converted to frames here because `max_duration_sec` is a user unit (seconds)
  while the audio thread's criterion can only be frames (one integer comparison). The
  conversion point must be unique or the two sites drift.
- The effective limit is written to the log because the first thing to establish for a report
  like "capture stopped by itself at 1 s" is whether the host only played 1 s, the user set the
  limit to 1 s, or an internal criterion closed early. All three look the same in the UI, and
  only `start()` knows the frames actually in effect. Once per session.

## `end_preview`

It cannot simply call `stop()`: VEGAS preview calls `setProcessing(false)` between chunks, and
if every suspension stopped recording the user would press record again for each preview. Only
**this pass's** take ends, the armed state is unchanged, and the next preview starts directly.

## `discard_bypass`

Every lifecycle entry must clear it. Those blocks were parked during lock contention of the
"previous recording" and their project positions belong to the **previous take**. If not
cleared, the first block after the next `start()` would replay them first, and the new take
would start with a piece of material at an old position that has nothing to do with this
performance (the user sees "an extra piece in front of what I just recorded").

## `manifest` / `restore_manifest`

Only paths are stored, not PCM: the component state budget is 64 MiB and 4 minutes of stereo at
96 kHz is already 184 MB; the component state also goes into every host save and undo snapshot.
The manifest is a few KB.

Geometry is recorded, not only the path: the sidecar lives in the **local** cache directory while
the manifest travels with the host project. When a project is copied to another machine the file
does not follow, and then the user must see "N segments, X seconds of captured audio are not
local", not a log line plus an empty timeline. These numbers are known **only** at record time
(once the file is gone they cannot be queried), so they must be written into the manifest. The
`active` field is kept because it is part of the manifest format (old projects have it) with the
meaning "latest recording"; on read-back it is for display only and no longer decides what is
rendered.

`restore_manifest`:

- A failing entry is only skipped: one sidecar deleted by the user or absent on another machine
  must not fail the **whole** manifest, the other takes are still good. Per-entry degradation is
  the same discipline as on the render path.
- The failure is reported too: the most common cause on this path is not "the file is corrupt"
  but **the project was copied to another machine**. Skipping silently would show the user
  "parameters are there, sound is gone" with no idea what happened. Recording the manifest
  geometry lets the UI say which segments are lost and for how long.
- A segment count of 0 must not panic: `sidecar::read` returns an empty `Vec` for a file with a
  complete header and an empty segment table, and this code used to index `segments[0]`
  directly. It runs on the **host's setState thread** and crosses the C ABI: a panic is a host
  crash with no attribution. Consistent with per-entry degradation: record it as missing and
  restore the next one.
- The sidecar format carries no pre-roll frame count (it is only the on-disk copy of segment
  PCM), so a restored take reports 0: "unknown", not "confirmed zero". The T11 warning is issued
  only on the promote path and is not falsely raised by the restore path.
- The take id allocator must skip restored ids, otherwise the next recording overwrites an
  existing file.
- The revision is advanced because restore changed the material, so timeline and render must
  restart; otherwise a freshly opened project would stay in "no material" until the user did
  something else.

## `delete_take`

The on-disk copy is deleted outright because a sidecar is a discardable capture cache and the
manifest is its only referrer (same handling as `clear`, see `sidecar::remove`).

There is no "select take": projection spans all takes (the later recording wins), so "which one
is active" no longer decides anything, and keeping a switch that decides no behaviour would only
make the user think it does something. To change how one recording sounds, delete the take
covering it.

## `bump_revision`

The map is a **derived quantity** of the take set: whenever material changes, which segment lands
where in the project may change. Hanging publication on this one action (advancing the material
generation) means there is no path that "forgot to publish the map", and the symptom of such an
omission would be "output falls back to pass-through", very hard to attribute.

## `observe` / `on_block`

Observation and capture are in one function because both read the **same block view**
(position, sample rate, input planes, playing flag). Two entries would pass that view twice, and
their order (observation first, capture second) must be kept: `saw_context` is the gate of the
record button and must be updated before capture.

The whole logic is inside `try_lock` because writes to capture state must be mutually exclusive
with "seal/collect segment". Failing to get the lock only means a **non-audio thread is holding
it** (refill, collect, promote), and the only correct choice at that moment is to skip this
block; blocking would turn into an audio-thread stutter of the DAW.

Observation is independent of arming. This is why Capture used to be unusable on every host:
the panel's record button is gated by `canCapture` (= `saw_context`), and `saw_context` was only
updated in `on_block` **after arming**, so "you must record once before you can record": the
button was always grey and the user had no way to start. Observing costs a few atomic writes plus
one buffer shape check (`capture_view` neither allocates nor reads samples) and can be done on
every audio block.

`observe_with_stream` returns the **rising edge** of `kPlaying` (previous block false, this
block true). Capture uses it to "overwrite" between the stopped block and the real first block of
playback, and output uses it to release once again over the same interval.

`report_missing_input_once` is called from a non-audio thread because it logs (file IO), which
the audio thread must not do. It deserves its own log line because the UI symptom used to be only
"nothing moves": the recording reading sits at 0.0 s, the timeline is blank and playback is
silent. Writing the conclusion into the log means nobody has to guess between "no position", "no
input" and "not playing".

`on_block_with_context` details:

- When unarmed, any leftover "writing" flag must be withdrawn; offline preview must also take the
  processed-result branch of output arbitration instead of being mistaken for recording by the
  previous round's `recording_active`.
- The first authoritative block of the take is recorded by `note_stream_geometry` before
  `HostClock`, using the **raw host reading**. `block.start` must not be recorded again here: it
  is the effective position (R2 may have advanced it), not raw.
- T19: replaying blocks left by the previous contention must be done **after the lock is held**,
  otherwise the replay itself may fail. Order is fixed: old first, then new. `try` and not wait:
  the other holder of the bypass lock is the non-audio diagnostic reading (`bypass_pending`), and
  blocking in an audio callback is a priority inversion window; if the lock is not available the
  deferred blocks stay in their slots and are retried on the next block, nothing is lost.
- The replay needs the same lock; if it cannot be obtained the blocks are put back as they were,
  and a whole segment is never lost for one failed replay.
- T19: park rather than drop. When `capture` is held by a non-audio thread, the block is first
  copied into a bypass slot, and the next thread entering the lock replays in block-start order.
  Only when all slots are full is it really dropped, and counted.
- Writing and monitoring are separate: a Resting block in the start window writes no samples
  (avoids duplicates), but it still belongs to "this pass is recording", so output must monitor
  the input rather than the old take.
- The stop reasons are recorded because all three (rate change / out of memory / limit) are "not
  a user stop" with completely different remedies (change the rate / free memory / change the
  limit). The audio thread cannot log, so it leaves a reading.

## `defer_block`

It returns a bool because the caller must distinguish "parked" from "full, can only drop": the
latter must be counted in `blocks_dropped` so that "cannot keep up" becomes a readable number
instead of silent corruption. Planes shorter than declared count as full too: a host plane
shorter than the declared frame count is malformed input, and allocating a larger plane for it
would be allocating on the audio thread; it is treated as full and goes through the counting
path.

Zero-allocation key: planes come from the reuse pool (blocks returned by `recycle` after the
last replay), so capacity is usually exact. Only an empty pool (first contention of the round)
allocates once; a length shortfall happens only when the block size changes, at very low
frequency, and the counting path of `audio_boundary_tests` never goes through it (its block size
is constant).

`recycle` returns the whole block rather than only planes: the planes live inside
`DeferredBlock`, and returning only planes would mean taking them apart and putting them back
together, one more layer of structure; `defer_block` takes the planes via `pop_spare_planes`,
same shape. When the pool is full (capacity = slot count) it is dropped. If the lock is not
available (rare: a diagnostic reading holds it) the pool is skipped and the planes are released
with the block, the same degradation as a full pool; the next contention allocates once again.

`requeue`: if the lock is not available the block is dropped; the recorder's overwrite criterion
treats it as a Gap, which is preferable to hanging the audio callback on a lock.

## `service`

Driven periodically by the caller because the audio thread cannot allocate, so "which buffer is
used for the next segment" must be prepared ahead by a non-audio thread; this function is that
supply line.

It must also enter when unarmed: capture **stops itself** (limit, spare buffers exhausted, rate
change) and nothing is the user's action at those moments. If it returned early when unarmed,
the finished segments would stay inside capture: the UI would show "not recorded yet" while the
material sits in memory, and the next `start()` would overwrite it, so "auto stop at the limit"
would become "discard at the limit". Automatic promote is the answer to this.

It must not refill buffers when unarmed: refilling serves only "recording in progress", and
`start()` already prepared the first batch synchronously. Without the early exit, an idle Capture
instance would allocate `SPARE_BUFFERS` buffers on every heartbeat (2 x 8 s stereo, about 6 MB)
and hold them forever while recording nothing.

T19, allocation outside the lock: the old implementation allocated up to `SPARE_BUFFERS` 8 s
stereo buffers (about 6 MB, and zeroed) while holding the lock. During those milliseconds every
`try_lock` of the audio thread failed, so whole audio blocks were dropped, leaving a hole in the
snapshot and a "click" at that point in playback. Now the missing buffers are prepared outside the
lock first and the locked section only pushes them in.

## `capture_readings`

All readings are taken in one lock acquisition. The recording reading, recording band and two
booleans used to take the `capture` lock once each, while the audio thread writes with `try_lock`
on the same lock and **skips that block of audio** on failure. The UI polls every 200 ms, so three
acquisitions are three chances to drop a block. One combined read lowers the probability to a
third and also makes the readings consistent by construction ("position from this millisecond,
segment count from the next" cannot appear).

When unarmed the lock is not taken: in 99% of polls nothing is recording, and nothing new can
grow in `capture` (`start()` is one of the only writers).

There are no recording readings in standby: those readings (frames recorded, peak, segment
count) are all zero before the host plays, and "0.0 s recorded" is exactly the sentence with
which the user misreads standby as a failure. The answer for standby is "waiting for you to
press play", not "already recorded zero".

## `material_summary`, `material_span`, `capture_diagnostics`

- The clip count is taken from the projection and not summed per take: the user sees the
  projected timeline, and parts covered by a re-record are no longer there. Summing per take
  would report a number the user cannot see.
- The span is the union of all takes: the user asks "where is what I just recorded", and every
  recording counts. Reporting only the latest would make the locating jump to a short phrase
  after a re-record, while the user wants to see the whole result.
- Diagnostics use `try_lock` and not a blocking lock: diagnostics may be called in the actor
  heartbeat, and holding the `capture` lock would make the audio thread's `try_lock` fail and skip
  the whole block. If diagnostics cannot be read they are read next round and must never affect
  recording.

## `status`

"Standby" is its own tier: after arming and before the host plays, material is necessarily zero,
and that is a different wait than "recording": the first waits for the user to press play, the
second accumulates material. Merging them into "0.0 s recorded" makes standby look like a failure
(the user feedback "pressed record, no response").

## `render_input` and related

Render input of all material: `(timeline, regions, sources)`, the **same types** as the ARA
path, so downstream (render, export, snapshot) is fully shared and Capture needs no fork.

It returns `None` when there is nothing renderable because the render path takes "is there
anything to render" as its criterion (see `renders()` and the early exit in
`capture_prepare_job`); an empty timeline there means "not recorded yet", not "an empty track".

Division of labour with production: the production side goes through
`ExtensionOwner::capture_render_input` (which also merges user curves from the session timeline);
this "capture-store geometry only" version serves tests and diagnostics that verify the
projection itself.

T14: the coverage start must sit on the **earliest captured segment start**; later means leading
silence was dropped in the projection stage, and playback would switch source at that position.

`session_timeline` is separate from `render_input` because the render path wants an
`AraPlaybackRegion` while the editor wants "what the UI should show". Before any material exists
(the user has not recorded) the editor must get an **empty** timeline and not `None`, otherwise the
UI would stay at "no timeline" rather than "no content yet, please record".

`regions_for_timeline` must be able to swap the timeline: the one the editor session holds carries
the user curves (parameters are the whole content of "processing" in the Capture form), while the
capture store's one has only geometry. Render uses the former's curves and the latter's PCM.

## `feed_anchor`, `publish_tape_probe`, `publish_project_map`

`hint` in `feed_anchor` is the position the host reported on **this block**; how far to trust it
depends on what the host is doing (see `ProjectMapCell::anchor`): in preview it is the playhead,
in Render As it is the previous playhead. The criterion is a single observable question: does it
fall inside the clip's project window. With no mapping `None` is returned and the caller passes
through instead of guessing a position.

`feed_anchor_probed` makes the block optional because only blocks of pinned feed streams are
worth comparing; in normal playback the host reports a position on every block and that position
is authoritative, so comparing against the whole material only burns budget.

`publish_tape_probe` hangs the locator on the map because it belongs to the "tape to project
frame" table, which lives in `project_map`. With it attached to the table, the audio thread
touches a single leaf lock when it takes it and does not have to go back to the publisher for
samples. It must be published in the same publication as `raw_tape`.

`publish_project_map_for_test` is for diagnostics and tests. The criterion "content check moves the
anchor to the correct position" must be assertable in an environment **without real recordings**
(recording needs a host); the table is plain data, and handing it in directly is the only way to
get that criterion into CI. It is not `#[cfg(test)]` because cross-crate tests (the integration
cases of `hifishifter-plugin`) compile this crate as a **normal dependency**, where `cfg(test)`
items do not exist. `for_test` in the name and `#[doc(hidden)]` are the substitute for that
boundary: it does not appear in docs and will not be mistaken for a production entry.

`publish_project_map` must be called explicitly after promote: the reader of the map is the audio
thread, and it never builds the projection cache. Waiting for some non-audio caller to build the
cache "on the way" would leave the first preview without a map for an undefined length of time,
and output during that time is pass-through. So promote publishes once at its end.

`raw_tape` returns the **unprocessed** PCM as a snapshot ready to publish ("raw tape"). It uses
the shape of `CaptureTape` because the processed result and the raw tape then have the same
shape, so the audio thread has just one branch, "which publisher": no second read path, second
budget or second reclamation. The laying out happens in `timeline` because it must share the
projection's coverage rules (the later one wins, silent pieces do not appear), otherwise "the raw
tape heard" and "what is seen on the timeline" would diverge. Allocation is on the publisher side
and not by the audio thread handing in buffers: publication happens only once when material
changes, and the publisher (UI thread / session actor) is not a real-time thread anyway.

## `promote`

The diagnostic data (pre-roll frames and parked counts) is read before `reset_after_promote`
because both are zeroed by the reset and are the only record of "what evidence this recording
really obtained".

The coverage log is required. Round 16's T1 let leading silence enter the segment head, but no
reading answered "did it really enter". When `pre_roll_frames == 0` while this recording did go
through the start window (blocks were parked / the window was bridged), the snapshot's coverage
start falls on the **content start** rather than the playback start; playback then makes a "host
audio to processed result" switch at that position, which sounds like the user-reported "one
click within 0.7 s of the start". The log makes that conclusion an observable fact and changes no
behaviour.

The I-1 reading is the only authoritative answer to "is there a false hole in this recording".
Four numbers each answer one thing:

- `frames` / `rate`: how long the material is (converted to seconds to match what the user hears);
- `coverage`: the number of ranges whose samples we really copied; `gaps` are the holes between them;
- `lead_in`: the offset in the tape of the first frame that belongs to us (**must** be 0 or only a
  real loss at the start).

`lead_in` and `first_signal_at` are on the same line because: when the two are close the coverage
table is right (that part was never ours); when `lead_in` is clearly larger than
`first_signal_at`, we declared a piece of **real recording** a hole, so the playback side falls
back to host audio (the parameter line has no effect) and clicks at the boundary. Round 23 was the
latter (0.658 s).

False hole: if non-zero samples exist before `lead_in`, a real recording was declared a hole. The
playback side falls back to host audio there (the parameter line has no effect) and clicks at the
boundary, which is the shape of round 23. This reading is ERROR level: once true, the problem is
certainly in the coverage table and nowhere else.

Persisting at promote and not waiting for `getState`: writing is **one** tens-of-MB write;
putting it in `getState` would write it again on every host autosave. Promote is something the
user has just done, has a clear meaning ("I just finished recording") and happens once. A failed
write must not lose the recording: the in-memory copy is still usable, only not available after a
restart.

Old takes are kept rather than overwritten because the user must be able to compare between two
recordings. Memory is bounded by `max_duration_sec` and the global budget together; explicit
cleanup is `clear()`. The revision is advanced because new material means timeline, raw tape and
synthesized results all start again.

## `allocate_spare`

When the reservation fails it returns `None` instead of allocating: when the budget is exhausted,
allocating would turn "memory over limit" into an OOM crash rather than an explainable "recording
stopped".

## `CaptureRenderInput`

Why a segment maps to a take-level source: **one source per take** (key `timeline::source_id`),
not one per segment, because a clip can span segments (see the `timeline.rs` module header) and a
clip can only reference one source. It is an alias rather than an inline tuple because the
meaning and order of the three return values is the contract of this path; written twice, someday
the order would be swapped (compiles, plays misaligned). With a name the type is the
documentation.

## `coverage_shape`

The `[capture] take` line must answer: "are there frames in this recording that we did **not
record**". One range and 0 holes is the healthy shape; more than one range means there are holes
in the middle, and each side of a hole is a "host audio to processed result" switch, which is
"random clicks during playback".

Division of labour with `lead_in`: `lead_in` only looks at the start of the **first** range (how
much is missing at the beginning), this function only looks at how many holes are in the
**middle** (how many times it broke midway). Together they distinguish "the single one in the
start window" from "one for every resync".

## `note_coverage_start_gap`

The snapshot's `origin_sample` comes directly from the start of the earliest clip
(`render/input.rs`). Once it is later than the earliest segment start, playback switches from "host
audio" to "processed result" at that position, which the user hears as a "click". This log turns
"the coverage start dangles" from an unattributable phenomenon into a measurable difference (T14).
It only reads facts and changes no behaviour.

## `regions_for`

`AraPlaybackRegion` is reused because the render entry (`RenderInput`) takes it as the reference
for both geometry validation and frame count calculation. Capture clips map to it 1:1 (1:1
mapping, no stretch, no fade), so the synthesized region is an exact description, and **not a
single line of the downstream render path needs to change**.

## Tests

- A fully silent recording is still material: projection trims whole silent parts
  (`timeline::project`, `is_silent` branch), so `summary.clips == 0`, while `has_material` used
  to be decided by `clips > 0`; "plugin not connected to this track's audio", the most common
  failure, would then count as "no material" and output arbitration would skip the raw tape and
  pass the host audio through. That sounds like sound, so "my edit has no effect" is harder to
  notice than silence.
- Observation does not need arming: the record button is gated by `canCapture` (= `saw_context`)
  and observation used to occur after arming, so "you must record before you can record" made
  the button grey and Capture unusable on **all** hosts.
- Armed-after-recording and host playing again is no longer "recording": `is_recording()` used
  `capture_started || host_playing`; not pressing stop after recording is normal, and as soon as
  the host plays `host_playing` is true, so the whole playback was judged "recording" and output
  arbitration used pass-through, **overriding the already synthesized processed result**. The
  in-place protection is kept: pass-through is needed only when capture really writes into the
  material, which is the semantics of `capture_started` (`on_block` writes no sample when not
  playing). After recording and stopping, host playback is also not "recording": the suspect "not
  stopped after recording means `armed` stays, so the next playback is entirely judged recording"
  was measured not to hold, since `stop()` clears `armed`.
- Options clamping: `0` is asserted separately because it is the "unlimited" sentinel while
  negatives must fall back to the minimum; mixing them would let a typo silently switch the limit
  off.
- Persistence acceptance: the value of persistence is "still there next time it is opened";
  testing only "a file was written" is not enough. The restore path must read the segments back,
  rebuild the timeline and make `has_material` true, otherwise the user sees an empty panel and a
  file sitting on disk.
- Missing sidecar: the user may have cleared the cache or copied the project to another machine;
  one missing entry must not fail the whole manifest (that would turn "one recording is missing"
  into "all recordings are gone").
- Missing audio must be reported with geometry: if it were only `log::warn!` and a skip, the
  user would see "parameters are there, sound is gone" and have no idea what happened. The
  `frames` / `startSec` in the manifest are the **only** information left to say how long was lost
  and from where, because the file is gone.
