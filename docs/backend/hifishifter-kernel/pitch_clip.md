# pitch_clip.rs

Source: `backend/hifishifter-kernel/src/pitch_clip.rs`

Per-clip pitch + level analysis: the global result cache, analysis scheduling, the content
key and the trim / resample math that maps the full-source curves onto a clip's visible
interval.

## Result cache

Each entry is the pitch + level curve of the **whole source file** (full-analysis strategy:
the key contains only the source content signature, trim/rate changes are applied on demand at
assembly time). A long source can reach several MB per entry, so the cache must be bounded by
both entry count and bytes, in line with the other PCM caches (`ByteBudgetCache`).

Why it must be a true LRU: the old implementation evicted with `HashMap` + `keys().take(n)`,
and `HashMap::keys()` iterates in hash order, i.e. random eviction. A large entry that was
just computed could be evicted immediately, and since the key is a deterministic hash the next
schedule misses and decodes + infers the whole file again, causing thrashing.

The default byte budget is 1/16 of the PCM budget (1 GB -> 64 MB). Pitch curves are two
orders of magnitude smaller than PCM; following the existing ratios in the repo (formant 1/8,
synthesis cache 1/2) a more conservative value suffices, and 64 MB holds dozens of long
curves. `HIFISHIFTER_CLIP_PITCH_CACHE_MAX_ENTRIES=0` means "unlimited entries"; LruCache needs
a finite capacity, so a large value stands in and the byte budget is the real bound.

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

## `compute_frame_levels`

Why peak and not RMS: the DYN panel draws the **peak envelope** (min/max columns of the
waveform mipmap). Only a baseline with the same definition makes "dashed line = original"
follow the unedited waveform, and lets the user see the waveform follow a drawn target level
immediately: the core feedback loop of this parameter. With RMS the waveform would
systematically sit one crest factor above the curve (3 dB for a steady sine), so the dashed
line and the waveform, and the curve and the waveform, would always differ.

The gain is a ratio (`target / original`), so the definition only decides "how loud is 1.0"
and does not affect gain correctness; using the peak anchors it at the DAW peak meter's 0
dBFS.

The time grid must be defined by real division (never round the hop first): the center of
frame `h` is fixed at `h x (fp/1000) x sr` seconds. When this is not an integer number of
samples (44.1 kHz + 5 ms frames = 220.5 samples/frame), rounding the hop first and accumulating
is wrong: `round(220.5) = 221` advances every frame by 0.5 sample extra, accumulating a drift
of 2.27 ms/s, already 68 ms at 30 s (about "detected value 0.07 s left of the real one"), growing
linearly and misaligning against the real audio frame by frame. Rounding only happens when
converting **that frame's window boundaries**.

## `align_to_level_grid`

Why the level wins: the level frame count is defined by the **real sample count**
(`ceil(samples / real hop)`, see `compute_frame_levels`), while the f0 frame count is the
pitch detector's own convention (FCPE measured one frame short of the level). Both curves go
into the same `CachedClipPitch` and downstream (`trim_and_resample_*`, assembly, export)
assumes they are frame-aligned; a one-frame mismatch shows up as the two curves of the same
clip being shifted by one cell, with no error.

## `source_path_is_readable`

Why it is asked: the original line (`pitch_orig`) can only be assembled from the **analysis
side**, which reads materialized real files. In the render view `source_path` is the host's
**source handle** (ARA `AudioSource.persistentID`), not a path; assembling the original line
from it only gives a column of 0s, and a "column of 0s marked as ready" baseline would be
taken by the render gate as "the original line exists", so the first render goes to the
vocoder with an empty reference (the user hears "the parameter line is drawn but the sound did
not change"). The criterion is the same implementation as the scheduler (same 10 s TTL
cache), with no extra stat.

## `clip_pitch_key`

The content key of this clip: the single key construction point of the repo.

Why the signature has no timeline / root track / clip media fields: see
`ClipContentIdentity`; the key may only be computed from **one identity**. The earlier
signature required callers to pass the clip in, so every call site read `source_path` /
`content_id` / `source_file_fingerprint` from the clip itself, and those three fields are
**view-dependent** (in the render view `source_path` is the ARA source's persistentID, in the
editor/analysis view it is the file path of the materialized analysis copy). The same content
then computed two keys while the cache has only one slot: analysis wrote under key A and
rendering read with key B, "write succeeds, read finds nothing".

Why `length_sec` is still looked at: it is not part of the key but the criterion for "does
this clip have analyzable content": a zero-length clip has no frames to analyze, and
returning `None` early lets the scheduler skip it.

## `CONTENT_GENERATIONS`

The single authority of content generations: token -> generation.

Why generations live here and not in `ClipContentIdentity`: a generation answers "did this
**content** change", not "what does this **clip** remember". Putting it in the value object
would require every view to copy it, and views diverge by nature (the editor view's
`source_path` is a materialized copy, the render view's an ARA persistentID), which is the
defect class being eliminated. In a process-level registry the publisher writes once and all
views read the same copy, so the key is structurally unique. Lifetime: process-level; the
publisher (ARA model / Capture) writes it at the moment the content changes generation.

Bounded: tokens are content identities and a long session may see many (one per material
swap). Above 4096 the whole table is cleared; the cost is "re-analyze each source once", the
benefit is that this table can never become a second memory leak.

## `CONTENT_KEY_NAMESPACE`

Identity to key: the only key construction point; change the key composition only here. Why
the key is a readable string rather than a hash (two reasons, both bitten on real machines):

1. Content generation must be able to invalidate by content. The publisher says "the content
   of this source changed", and the cache is stored by key; a hashed key cannot be reversed
   and the only option would be to clear the whole table (re-analyzing everything). A readable
   key turns "evict by content token prefix" into a linear scan whose cost is proportional to
   the one that really changed.
2. Diagnosis must be visible at a glance. The most expensive log line on site is "the two keys
   differ", and two 64-bit hex strings answer neither "where do they differ" nor "which view
   computed this". A readable key writes the token and generation into the key, and one string
   comparison locates the difference.

## `ClipPitchCurve`

The reference pitch curve of a clip (the one pushed to the frontend to draw the reference
line).

Why it lives in the kernel: App and plugin both send the same curve, and the math of "trim to
the clip window + resample" exists only once (`trim_and_resample_midi`). Previously the two
implementations lived in the App's engine and the plugin; the plugin one simply did not exist,
so the plugin never had a `clip_pitch_data` event, the reference line depended on the frontend
fetching it, and it disappeared permanently after one move.

`source_window_sec` says **which part of the source this curve describes**. The frontend uses
it to decide whether the curve still belongs to the clip's current window: moving a clip does
not change the window (the curve is still valid, only drawn elsewhere), while trim / stretch
changes the window (the curve must be refetched). Without it the frontend could only compare
`curveStartSec`, which is a **project position**: any move would judge it stale, exactly the
reported "reference line disappears after moving".

## `clip_pitch_data_needs_emit`

Why the criterion is the "visible window" and not the "source file": the curve is pushed after
trimming + resampling to `[start_sec, start_sec + length_sec)`; if any part of the window
changes, the old curve no longer corresponds to this clip.

The old implementation split this into three inline criteria and missed two classes:

- **creation** (the right half of a split): `old` being `None` always skipped, and a content
  cache hit does not go through the `ClipPitchReady` callback, so it never got a curve;
- **`length_sec` only** (Loop split): not among the four compared items, so the left half kept
  the curve from before the split, which was **longer than the clip**.

Why bitwise equality rather than a tolerance: this asks "did the user touch it", not "are the
values practically equal"; the persisted values are exact and the optimistic values of
intermediate frames do not pass this path.

## `clip_pitch_emit_key`

Why a hash and not a field-by-field comparison: the comparison list exists once (right
there), but the consumer needs "has it changed compared to the last push", so it must keep the
previous state at hand. Keeping the whole `Clip` would keep every clip's waveform preview and
MIDI content resident (tens of MB for 52 clips); keeping a `u64` costs nothing.

## `get_clip_level_global`

Clones only `level`: the caller (`dyn_analysis`) does not need pitch. The old implementation
cloned the whole entry (both full-length curves of pitch + level), copying several MB for
nothing on every assembly of a long source. It also does **not** compute synchronously on a
miss: callers should trigger async precompute via `schedule_clip_pitch_jobs` beforehand.

## `analyze_clip_for_syllables_isolated`

The only difference from `analyze_clip_for_syllables` is that it does **not write the result
into the global render cache**. Audio analysis always runs on the slow-lane worker, while the
global cache is a shared resource the render thread also reads and writes; letting one
explicit analysis push a whole long source into the render cache would evict entries that are
really needed and would let an "analysis failure" leave a half-usable cache behind.

## `clip_pitch_cache_key`

Why this accessor exists: two places need it and both must use **the same ruler as the
cache**: the write point after analysis (`store_clip_pitch_cache`) and on-site diagnostics
("where do the keys computed by the two views differ"). Letting each recompute would write the
key composition three times.

## `store_clip_pitch_cache`

Revoking negative memory: this content produced data now (for example the file was temporarily
unreadable the last time), so the conclusion "it cannot produce an original line" no longer
holds. Keeping it would make the render gate keep passing degraded renders, and the user would
not hear processing results that could already be computed.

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

## `analyze_clip_pitch_and_level_cancellable`

Why it exists: analysis of very long material can last minutes. Without cancellation between
chunks, after the user switches projects the old material has to finish entirely before
anything is released, and the analysis working set is exactly where the memory peak sits. A
hit returns `None` and the caller treats it as "no result" (the result belonged to the
abandoned project anyway).

The frame grid: `midi` and `level` must be frame-aligned, enforced at this one place. They are
produced by **two different paths**: level via `compute_frame_levels` (frames =
`ceil(samples / real hop)`), pitch via FCPE (frame count is the model's own convention, measured
**one frame short** of the level). Downstream (`trim_and_resample_*`,
`assemble_pitch_orig_from_cache`, export) assumes one grid; a one-frame mismatch shows up as
the two curves of the same clip shifted by one cell, without any error. The level wins because
its frame count is defined by the **real sample count**, while the pitch count is a detail of
the model implementation: the shorter one is padded with silence (0, the same meaning as "no
F0 in this frame") and the longer one truncated, never padding the level the other way.

The failure branch is a real failure but rate-limited: one per clip; one bad source can fail a
whole batch and per-clip ERRORs would wash out the genuinely unique one.

## `analyze_whole_source`

Why it is kept: two uses.

1. The escape valve when `HIFISHIFTER_PITCH_CHUNK_SEC=0`: chunking introduces sub-frame
   approximations at chunk boundaries, and when chunking is suspected one switch returns to
   the "exactly as before" behavior;
2. The **reference baseline** of chunked results: regression tests compare the two frame by
   frame (see the test module of this file).

The cost is memory linear in the material length: 1 hour of 44.1 kHz stereo peaks at about
1.9 GB, hence it is off by default. Add new analysis logic to the chunked path, not here.

Details inside: the analysis rate is always 44.1 kHz and most material already is.
`linear_resample_interleaved` does `input.to_vec()` when the rates are equal, i.e. copies the
whole decode once more (1 hour of stereo = 1.27 GB); move it instead, the source buffer is not
used afterwards (the decode path of `audio_engine/io.rs` already does the same for long
audio). After resampling the decode buffer is released explicitly, otherwise it lives to the
end of the analysis (the whole stereo PCM on long material).

Why mono is f32 and not f64: FCPE's input is f32 anyway and the first thing it does internally
is convert the whole f64 to f32; level analysis only takes the peak inside a 20 ms window. f64
would double the resident size of the whole material and convert it back at the inference
entry: two extra 635 MB buffers on 1 hour of material. Accumulation (mean / peak) still uses
f64 scalars, so precision is unaffected.

Per-frame level uses the DC-removed but **unnormalized** signal: normalization (scale) is a
dynamic-range stretch prepared for FCPE; counting it into the level would make loudness
repeatedly rewritten by "how loud this segment is" and DYN's target level would lose its
absolute meaning. The level is computed first and `mono` is then normalized **in place**; the
other order needs another full copy of the pre-normalization form.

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

## `GLOBAL_UNPRODUCIBLE`

Content keys already **proven unable to produce** an original line (see
`clip_pitch_analysis_can_be_produced`).

Why a "negative memory" is needed: the render gate asks "do we wait for this root's original
line". Waiting is right (the original line is one of the render inputs) but it **must be
bounded**: once the scheduler has proven that this content can produce nothing (source file
missing, analysis finished without any data), continuing to wait means waiting for something
that will not come. Rendering never runs and the user sees neither processing results nor
progress (user report: the status bar stuck on "applying automatically", the drawn parameter
line never took effect).

It is recorded on the **content key** and not the clip id: the ability to produce is a
property of the content (source file) and has nothing to do with where it sits on the
timeline, and a different material is naturally a new key.

Why the gate does not write it itself: the gate is a pure query. This memory is written only
by the **scheduler and producer side**: they are the evidence source for "already tried and
really cannot produce".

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

## `trim_and_resample_curve`

The math of `trim_and_resample_midi` is independent of the parameter kind (trim window, Loop
wrap, reverse anchoring, leading silence, resampling by rate), so this delegates directly and
only provides a semantically correct name, avoiding a misleading "midi" in the level analysis.
A **single implementation**; do not copy it elsewhere.

## `trim_and_resample_midi`

Slice end: at rate about 1 it must be exactly `target_frames` frames. The consumption window
is `[src_start, src_start + len x rate)` in the source domain, which at rate = 1 is exactly
`target_frames` frames. Using `round(source_end_sec / fp)` for the end gives `target_frames
+/- 1` when the fractional parts of the two ends cross 0.5 in opposite directions, and
`resample_curve_linear` then scales **the whole curve** linearly by one frame: relative to
`pv.orig` (a frame-by-frame point mapping) the curve drifts along the Clip, more and more
towards the Clip end (5 ms, visible when zoomed in). The audio itself is a frame-by-frame point
mapping, and aligning to the audio is the correct solution.

Time-stretch ratio validation: `trimmed.len() / target_frames` is the **time-stretch ratio**:
how many source frames are in the window versus how many frames are laid out on the timeline;
their quotient must equal `rate`. Any systematic deviation appears as "pitch right, duration
off", hard for the ear to localize, but provable with one number. A deviation of 8.8% was seen
on site (`rate=0.92` with a window computed as forward); every log line was "normal" at the
time and nothing said the two numbers did not match.

The final trace probe is not warn: it fires per clip and per render pass and is not an
anomaly; warn would format 8 values and flood the log on every render. The CLAMP / MISMATCH
above are the real anomalies (kept at warn).

## `assemble_nonloop_pitch_from_window`

Must also clamp to the curve length: the window end may legally pass the cache end (the editor
allows extending a Clip without bound beyond the media, and that part must be silent). The
earlier test only compared `idx >= win_end_frame`, so with "window out of range + index
between win_end and the cache end" it indexed out of bounds: the curve upper bound must take
part in the decision, otherwise this is a certain panic (panic=abort in release, the whole
application crashes).

History: the pitch path hid most scenarios with the caller's `window_crosses_media`
pre-check, but it still fires as soon as the window end exceeds the cache length and the curve
is shorter than `win_end`; the DYN level curve length does not necessarily equal the pitch
frame count frame by frame, so this path was hit often.

The upper bound must be the **unrounded** window end: the consumption window is
`[win_start, win_end)` and sample target-1 of the output still maps to a source coordinate <
win_end; rounding `win_end` first and then comparing would judge **the last legal sample** out
of range and zero it when the fractional part is < 0.5. Symptom: one frame (5 ms, about 17 px
zoomed in) missing at the Clip end, exactly the tail the user stares at.
