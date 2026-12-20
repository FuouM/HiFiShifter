# clip_jobs.rs

Source: `backend/hifishifter-kernel/src/pitch_analysis/clip_jobs.rs`

Analysis job scheduling: generation token, worker pool, per-job lifecycle, the shared
candidate predicate and the DYN panel roots. Moved here from the former `pitch_clip.rs`.

## Analysis generation

Pitch analysis is heavy work ("decode the whole source + full FCPE inference"); one task on a
long source can take minutes. Analysis threads are detached (no `JoinHandle`) and cannot be
joined or aborted, so a generation token provides cooperative cancellation: switching projects
bumps the generation and threads compare the generation they started with at key points (after
obtaining the result, before the cache write); on mismatch they discard the result and exit.

Why discarding instead of writing as usual: the cache key derives from the source content
signature, and no clip in the new project can produce the same key. Writing would put a
permanently unreachable, never-cleaned entry into the global cache, the direct source of
"memory does not drop after switching projects". The same pattern is used for channel scans in
`commands::channel_scan` (`bump_generation`).

## `schedule_clip_pitch_jobs`

Why the file check comes after the key: the gate (`clip_pitch_analysis_can_be_produced`) needs
**this key** to know that "this content has been proven unable to produce anything" and stop
blocking rendering. With the check before the key the key is not computed yet and there is
nowhere to record the conclusion, so a missing source file would keep the render gate true
forever: rendering never runs and the status bar stays on "applying automatically" (user
report).

Why one line per round: the old implementation logged "one line per clip HIT/MISS/inflight";
starting a 52-clip project already gave 104+ lines that all answer the same question (how many
need computing this round). The summary answers it directly; per-clip detail stays at trace.

The event sink is the kernel's process-level one (`crate::events::events()`), which handles
"is a host online" itself; call sites no longer hold a `tauri::AppHandle` to null-check, which
was exactly why this module could not live without Tauri.

Shared timeline snapshot: a per-job `tl.clone()` would copy all curves of
`params_by_root_track` for each clip to analyze (MB per curve on a long project) and closures
hold those copies until the thread ends: 10 clips to analyze means a dozen pure curve copies.
Analysis only reads the timeline, so one shared copy suffices.

Concurrency bound: earlier each job got its own `std::thread::spawn`; a big project (hundreds
of clips to analyze) opened hundreds of threads at once, and all analysis serializes on the
same shared FCPE session mutex (`fcpe_onnx::SHARED_SESSION`), so the fan-out added no
parallelism and launched hundreds of "two full file scans" disk/CPU storms at the same time.
A fixed-size worker pool takes jobs from a shared queue: effective concurrency is clamped by
the session lock, and the pool size only decides the upper bound of simultaneously held
analysis working sets (the boundary of the memory peak).

## `run_pitch_analysis_job`

- Progress is traced, not warned: it is **per-clip progress**, not an event that "needs a
  human to look". Logging progress at WARN turns the WARN channel into "everything"; no such
  line was ever read on site, yet they pushed real alerts out of the 8 MiB rotation.
- Cancel between chunks: once the project switches exit early, otherwise the old material
  keeps its analysis working set until it finishes (the source of the memory peak).
- Cancel check: the project may have switched (or the cache cleared) during analysis. The
  result belongs to the old project: it must neither be written into the new project's global
  cache nor advance the old batch's progress.
- Why F0 and level are reported separately: `has_data` is true as soon as the level is
  non-empty (DYN needs it), so "FCPE unavailable, midi empty" would be disguised as a
  successful analysis. Site logs only showed `has_data=true`, "analysis complete" after 57 ms,
  while `pitch_orig` could never be assembled and the render gate stayed pending until a 60 s
  timeout. Two separate numbers make this degradation visible at a glance.
- Invariant, both curves on one grid: `analyze_clip_pitch_and_level_cancellable` aligned them
  before returning; asserting again here is because **a cache write cannot be rolled back**: a
  misaligned curve in the global cache would be treated as truth by every later assembly.
- Why inflight is released only **after the write**: it used to be cleared before, while the
  cache write happened a dozen lines later. In that window `maybe_schedule_pitch_orig` sees
  "no inflight, no cache" and starts another full analysis, and `schedule_analysis` is called
  after every command (pure read polls included). The user sees "analysis never finishes".
  Re-check the generation before writing: a project switch can still happen between the
  progress event and the cache write, and the write cannot be rolled back; once in the global
  cache the entry is unreachable and never cleaned in the new project.
- Why "no data" goes into negative memory: the analysis really ran and really produced nothing
  (decode failure / silence down to no frame-level result). The cache has no entry and nobody
  is notified, so the next schedule queues an identical task, and the render gate meanwhile
  keeps "waiting": rendering never runs and the user sees a never-converging "applying
  automatically" (user report). After recording the conclusion the gate stops waiting for it:
  degraded output (the kernel's established fallback when the original line is missing) is far
  better than a wasted wait.
- This branch stays WARN but must be rate-limited: it really "needs a look" (the render gate
  stops waiting for this line), but it happens per clip: one bad source can produce dozens at
  once. Compressing it to "one per 10 s + suppression count" keeps the systematic defect
  visible.

## `clip_is_analysis_candidate`

Whether this clip is selected for analysis: the single predicate shared by the scheduler and
the render gate.

Why both sides must be the same function: the render gate asks "do we wait for this root's
original line" (`root_pitch_assembly_pending`), and the analysis scheduler asks "do we run
analysis for this clip". If they disagree it is a **deadlock**: the gate waits for a task that
is never scheduled and rendering stays pending forever; the user sees "the drawn parameter
line has no effect" plus a never-converging error in the status bar. The invariant is written
in the comment of `pitch_analysis::analysis::assembly_gate_open`, and this function used to
have **its own copy** of the condition, which really did disagree twice:

1. **Hand-drawn curve + Compose off**: the gate was true through its fallback predicate
   (`does_clip_need_processor_render`), while this only accepted compose/dyn, so the scheduler
   skipped it and the wait was permanent.
2. **FCPE unavailable**: this skipped (no data can be produced) while the gate stayed true, so
   the wait was permanent.

Now both sides call this function and "disagree" is structurally impossible. `fcpe_available`
is a parameter instead of an internal query so the "no FCPE" branch can be covered by tests
(`fcpe_onnx::is_available` is optimistically true in tests).

Selection (any holds): Compose is on for the root (pitch curves need it); the root needs DYN
original level (**deliberately ignoring compose**: dynamics is a mix-level parameter, raw
audio tracks without synthesis support it too); the render gate needs it (hand-drawn curves,
active pitch edits, internal stretch, child-track formant offsets...). Data must also be
producible: F0 needs FCPE; the dyn level is produced by the same decode as the pitch and does
not depend on FCPE.

## `clip_pitch_analysis_can_be_produced`

Whether the clip's original line can still be produced, i.e. "waiting longer will really
yield a result".

Why the gate must ask this and not "can it be analyzed": `clip_is_analysis_candidate`
answers a **static** question: as long as the backend is available and the clip has a source
file it stays true, including after an analysis has **finished without producing anything**.
The render gate asks "do we wait". With the same static predicate "waiting" does not imply
"will produce": the scheduler skips (source file missing / non-positive clip length / empty
result so no cache write) while the gate stays true, and rendering never runs (user report).

So this subtracts two **dynamic** facts from the static predicate: the key cannot even be
built (the scheduler necessarily skips), and this content has been proven unable to produce
anything (`global_unproducible`). If neither holds nobody will produce it, and the gate must
let rendering pass. The kernel already has established fallback semantics when the original
line is missing (see "Allow it to work even when `pitch_orig` is missing (all zeros)" in
`PitchCurvesSnapshot::midi_at_time`): **degraded output is always better than an unsatisfiable
wait**, since the former at least still plays something.
