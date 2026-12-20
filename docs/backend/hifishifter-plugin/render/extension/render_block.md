# render_block.rs

Source: `backend/hifishifter-plugin/src/render/extension/render_block.rs`

Output arbitration: the single implementation that goes from "what should this block
play" to "write samples into the host planes". It only knows
`crate::audio_block::AudioBlock` (sample surface) and `crate::block_context::BlockContext`
(time facts); VST3 and CLAP each translate host data into those two types and then run
the same code.

## Why there must be exactly one implementation

Every branch on this path corresponds to a real bug report:

- on in-place hosts, clearing the output first also wipes the **input** ("the plugin is in
  the chain but produces no output");
- not clearing on stop leaks the previous block's residue ("a short, wrong sound");
- clearing before a layered copy deletes the host signal that is about to be copied;
- on an offline stream, a snapshot that is not ready must be reported as a failure,
  otherwise the frozen result is silence;
- an unknown process mode must pass through; treating it as a realtime stream pollutes
  capture and declick state.

Writing one copy per plugin format would let each conclusion drift separately.

## `RenderOutcome`

Not a `bool`, because failure has two different meanings: **this block produced nothing**
(offline snapshot not ready; the host should treat the frame as silence) and **the host
data is unusable** (invalid arguments / unsupported shape). The first is a normal state,
the second must be visible to the host. A single boolean would make them indistinguishable.

## `ExtensionOwner::render_block`

Call order is part of the contract:

1. editor-only role: pass through (the host's fade/gain/pre-FX must be preserved);
2. host item muted: fade out (clearing would be a step at the block start);
3. no project position: clear (nothing to choose from);
4. gate says "must not sound": fade out (again, no hard clear);
5. unknown process mode: pass through (the most honest degradation);
6. capture stage: it either writes the output itself (`Handled`) or says which publisher
   to read and whether outside the range the host signal passes through;
7. never clear **before** a layered copy: it fills the whole block and, in place, the
   "input" is this very buffer;
8. seam declick after the write (needs the previous block's tail and this block's new
   signal).

### Write-full audit

At the "high" level the buffer is pre-filled with NaN and rescanned before returning. It
must work on **all** return paths, so it wraps the arbitration function: arbitration has
six early returns, and inserting the audit in each would both miss some and turn "which
branch did not fill the buffer" back into a manual hunt.

Aliased planes are never pre-filled: on in-place hosts the output plane is the input plane,
so writing NaN would corrupt the host's samples, and the pass-through branch has no second
copy of the input to restore (see `AudioBlock::poison_outputs`). The returned count of
planes skipped because of aliasing is reported separately in the audit reading; it means
the block was never meant to be pre-filled, not that a write was missed.

Diagnostics may expose bugs but must not hand NaN to the host: when an unwritten sample is
found, non-finite samples are scrubbed to 0 before returning. The counts are carried out
by a non-realtime thread (`log_buffer_audit`). Missed writes usually happen exactly at a
dropout, and taking the log lock or doing file I/O on the audio thread would amplify the
fault (same rule as in `audio_stats`: no file writes, no log lock on the audio thread).

## `ExtensionOwner::render_block_inner`

Ordering notes for the branches:

- **Unknown `process_mode`** (the SDK defines only 0/1/2). Treating it as Realtime would
  write offline/unknown streams into the realtime capture and gate state. Pass-through is
  the most honest degradation. The check sits **before** the stopped-transport gate,
  because that branch defaults `evidence.stream` to Realtime and clears the realtime gate
  tail and declick state, which is exactly the pollution to avoid; stopped + unknown stream
  would land in the gate branch first. Pass-through writes no state, so it must be decided
  first.
- **Stopped-transport gate before `capture_stage`.** If the gate decides "silence" after a
  snapshot has been written, clearing the output no longer clears that block, so every
  stop or cursor move would leak a small block of audio from the **new** position. Decide
  first, write after.
- **Gate phase reporting.** "Position is moving but the gate is closed" is a structural
  error (that block would really be played), whereas a fade-out on stop is correct.
  Mixing both in one counter leaves no criterion.
- **Capture stage** is inserted before the snapshot output. Before any recording and with
  no material it is `PassThrough`: the plugin is fully transparent instead of silencing the
  whole track.
- **No clear before a layered copy.** It fills the block (snapshot inside the range, the
  **input** outside), and on an in-place host the input is the buffer itself.
- **Rate selection.** The snapshot is chosen by the authoritative `setupProcessing` rate;
  non-native rates (96k/192k...) use the nearest declared native snapshot, and
  `copy_block` resamples it linearly to the host output rate. The raw tape has a single
  copy (recorded at the project rate at capture time), so it does not take part in rate
  selection. The output rate is the one reported in `processContext` (the true rate of the
  host buffer); if missing or invalid it falls back to the `setupProcessing` declaration so
  a 0 does not trigger a pointless huge resample.
- **Input view.** Capture must replace the recorded range and keep the host signal
  elsewhere, and the "outside the range" distinction is only known before writing, so the
  input view is taken again. No allocation: `planes` only borrows the host buffer.
- **Declick after the snapshot write.** Seam declick crossfades the previous block's tail
  with the new signal; mixing after the write avoids a hard cut from the last frame of the
  old source to the first frame of the new one.
- **Removed protection (whole-block passthrough on cursor jump).** It used to trigger when
  the read cursor jumped more than 50 ms and replaced the **whole** block (a host block can
  be up to 6 s) with the host input. Passthrough is itself a source switch, giving a hard
  cut before and after; the audible click was the protection itself. Position now has one
  authority (`StreamGeometry` R1-R4), jumps can only happen at pass boundaries, and a pass
  boundary restarts anyway, so the single seam crossfade is enough.
- **MIDI preview** only enters non-Offline streams: Prefetch output is played later by the
  host and must be kept; Offline is the final render and must never contain the reference
  tone.
- **In-place silence mask.** On in-place hosts the mask is flattened (see
  `AudioBlock::in_place`): a "this part is silent" flag written by the snapshot would be
  read by our own capture on the next block as "the host gave no input". The mask is only
  a hint; "not silent" is always safe (worst case the host skips one optimisation).

## `ExtensionOwner::process_audio`

The full semantics of one `process`: **capture observation, then output arbitration**.

- **One entry point, not two.** Both format shells should answer one question: "what should
  this block play". Capture observation must precede arbitration (it decides whether the
  block position is trustworthy and whether to publish); leaving the order to callers would
  make each format restate the rule, and they would eventually diverge.
- **Evidence is not handed to the caller.** `BlockEvidence` is this crate's internal
  phase/split/gate conclusion; other formats have no use for it and would only lose fields
  in transit. It flows straight into `ExtensionOwner::render_block`.
- **`precision` comes from the shell.** It is the only source of the host's declared sample
  width (VST3 `symbolic_sample_size` / CLAP `data32:data64`); the shared layer cannot read
  the host ABI. Passing it in makes "64-bit means silence, with a stated reason" use one
  bookkeeping path for both formats.
- **`context` is an `Option`.** "The host gave no time facts" is a first-class state: VST3
  `process_context == nullptr` and CLAP `clap_process_t::transport == nullptr` mean the same
  thing. The CLAP shell used to always build a context with `project_time_samples = 0`, so
  "the host said nothing" was read as "this block is at project frame 0" and offline blocks
  took audio from the snapshot start. Both shells now pass `None`, and the render layer
  treats it as "no position".
- **Offline first block waits once for a snapshot** (see `await_offline_first_block`): the
  host's offline render thread is one to two orders of magnitude faster than realtime and
  offline preparation is queued asynchronously. Without the wait, the first block is silent
  and is baked into the whole export.
- **The process stream is read from the block.** `AudioBlock::mode` is the host's declared
  processing mode (VST3 `process_mode` / CLAP render mode), already fixed when the shells
  translated the buffers; passing it again would be a second source of the same fact. An
  unknown mode is unobservable, like a missing context (VST3 `capture_observe` expresses
  the same criterion with `ProcessStream::from_mode(mode)?`).
- **No time facts: skip observation.** Recording and positioning both need a project
  position, and the `sawContext` flag answers "did the host give a context at all"; lighting
  it without a context would light the record button on a host that cannot record.
- **No output: stop here.** Observation (recording, `canCapture`, host clock) depends only on
  input and position, not on the output bus, while arbitration needs writable planes. VST3's
  `num_samples == 0 || num_outputs == 0` early exit is this criterion and both formats must
  match; otherwise "the host did not connect our output" would make CLAP run arbitration
  for nothing on zero-channel blocks.

## `ExtensionOwner::begin_process_block`

The start of a block: periodic work plus sample-precision bookkeeping. It must run before
**any** shape check:

- `request_settle_if_overdue` is the only exit from the "host stops calling back" dead end,
  and must not be skipped because this block's output bus shape is invalid;
- `note_precision` lets the UI explain why the output is silent (with 64-bit host samples
  the plugin is silent by design). It used to be recorded only in the VST3 shell, so in CLAP
  sessions the reading was always "32-bit" and the silence had no stated reason.

The parameter is an `i32`, not an enum, because it is the same fact as VST3
`symbolic_sample_size` / CLAP `data32:data64`: 0 = 32-bit float, non-zero = unsupported
width. Each format converts once at the boundary and only this number is used afterwards.

## `ExtensionOwner::observe_input_block`

Observation of a block: offline pass bookkeeping, capture observation, host clock sampling.
The order is fixed here because the three steps answer three questions about the same block
and depend on each other:

- the offline pass gives the block's **local** start (Capture's 0-based start differs from
  the host project position);
- capture observation uses that start to decide where material is written and whether the
  position is trustworthy;
- host clock sampling must reuse the **same** trust conclusion; otherwise during
  `PendingAbsolute` it still draws the absolute-domain pre-roll (the user sees the cursor
  jump to 60 s and back).

These three steps used to be written separately: VST3 called them in order in the shell
while CLAP only ran part of them, so CLAP offline export never got the local start
(`offline_pass_active` was always false, so offline preparation did not require the user
curve and the result was the "unprocessed" sound), and precision was never recorded.
