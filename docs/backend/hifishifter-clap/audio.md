# audio.rs

Source: `backend/hifishifter-clap/src/audio.rs`

Adapts CLAP buffers to the neutral `AudioBlock`.

## Why VST3's `silence_flags` is not copied

CLAP's `constant_mask` is a hint that "this channel is constant for the whole block"; it is not
"fully silent and the buffer is still readable". Using the hint as a gate would mute recording and
output together. So the adapter **always reads and always fills the whole output**: only F32 is
processed, F64 is conservatively silenced and returns success, and in-place processing reads before
it writes.

## `AudioState`

The audio time state of one CLAP instance.

Why it is not a process-level static: sample rate, the `clap.render` mode and the observed
transport all follow the **instance**. Two tracks in one DAW process, each with this plugin, one at
48 kHz realtime and one at 96 kHz offline bounce, is completely normal. The earlier global
`SAMPLE_RATE` / `OFFLINE_RENDER` let the later-activated instance overwrite the earlier one, with
wrong project-position conversion, wrong offline flags, and "this track plays in realtime but is
marked offline" as the result. The state lives in `Instance` and each `process` reads its own copy.

Why the struct no longer holds `saw_transport` / `saw_offline` / `blocks`: they describe "what the
host actually gave", which is an observation bit of the **capture store** (`saw_context` /
`saw_input` / `saw_offline` in `CaptureStore::status`). Storing one fact twice lets the UI read
contradictory answers after some later change. This struct keeps only the two items that are
**its own**: the declared sample rate and the render mode.

### `AudioState::is_offline`

Why it is readable: the shared capture path keeps its books per stream (realtime / prefetch /
offline), and the `clap.render` mode is the only source of that fact; keeping it here means callers
need not store another copy.

## `AudioState::block_context`

Translates the CLAP time readings into the **shared** `BlockContext`; returns `None` when the host
gave no time facts.

Why there is no second neutral time type any more: this file once also built a `TransportFrame`
(`hifishifter-plugin-core::format`), so "the time facts of one block" had two descriptions in the
repository: VST3 used `BlockContext::from_vst3`, CLAP built a `TransportFrame` and converted it to a
`BlockContext` again. The latter had a single consumer yet had to maintain concepts such as
`position_trusted` / `playing: Option<bool>` that the former lacks, so the two formats could never
truly share the judgement "where is this block, and is it playing". Only `BlockContext` remains: it
is the **only** time input of rendering and capture.

`None` and "position 0" are two different things: `clap_process_t::transport` may be null and so
may VST3's `ProcessContext`. Both map to `None`, and the shared layer treats it as "no time facts"
(realtime silence, offline reports NotReady). Reading a null transport as "project frame 0" would
make an offline block take audio from the beginning of the snapshot: a data-correctness failure, not
a degradation.

A present transport does not imply a present position: CLAP lets the host give only tempo / meter
without any position axis (both axes absent, `transport_position` returns `None`). That is again
"the host said nothing" and maps to `None` on the same path as a null transport.

### Inside `block_context`

- `steady_time` is always `None`: it is the "steady counter of the callback", not a project
  position. The shared layer uses it as "frames advanced since the anchor", and a host may legally
  let it not grow with the block length (or not give it), which would stall position advance.
  Position advance is handled by the two existing paths, music+tempo and the block counter, the same
  code as VST3 uses.
- The system time is always `None`: CLAP has no system-time field (see
  `BlockContext::system_time`).
- Loop "validity" looks at the beat axis: the start and end are values on the beat timeline and are
  meaningless when the host gives no beat axis. Whether the loop is **running** is answered
  separately by `IS_LOOP_ACTIVE` (`cycle_active`).

## `sample_precision`

The authoritative reading of the sample width of this block: 0 = 32-bit float, non-zero = a width
this plugin cannot read.

Why it is decided by the output: CLAP's `clap_audio_buffer_t` expresses the width with two pointers
`data32` / `data64`; `data32` null with `data64` non-null means 64-bit. The output is "the side we
write", and it decides whether this block can produce at all: even if the input is 32-bit, a 64-bit
output cannot be written. It is the same fact and the same value convention as VST3's
`symbolic_sample_size`.

## `silence_outputs`

Zeroes the output planes: when the width cannot be read (or the shape is unsupported) the host must
still get a **definite** block of silence.

Why not return an error: the same trade-off as VST3's `silence_unsupported_sample_size`. A failure
makes most hosts kick the plugin out of the chain (the user sees "the plugin disappeared"); silent
but present is a diagnosable degradation, and the UI states the reason through
`CaptureStore::unsupported_precision`.

Why both widths are cleared: in a 64-bit block `data32` is null by definition, so clearing it has no
side effect; when "the bus shape is unsupported" (`audio_outputs_count > 1`) both pointers may be
non-null, and clearing only one would leave garbage of the other width in the host buffer. One
function, one criterion.

## `output_layout_supported`

Whether the output bus shape of this block is the one we declared (`0` = no output, `1` = a single
stereo output).

Why it is checked: the port table declares only one output (`crate::ports`); extra buses are things
we neither know what to write to nor does `AudioBlock` overwrite them, so what stays there is the
residue in the host buffer. VST3's `audio_abi::validate` answers `UnsupportedFormat` for the same
shape, and the two formats must reach the same conclusion.

## `block_from_clap`

Translates the CLAP `process` data into the shared neutral block.

Why the translation lives in the format shell: the field layout of `clap_audio_buffer_t`, the union
semantics of `data32`/`data64` and the correspondence of `channel_count` with the pointer array are
all knowledge of the **CLAP ABI**. The shared render layer deliberately does not know them: it only
faces "where the planes are, how many frames, whether it is in-place".

Why a block is returned even without writable output: "the host did not connect our output" and
"should this block be recorded" are two unrelated things (see `ExtensionOwner::capture_observe_block`).
Returning `None` would skip the observation entirely, so recording would be silent and `canCapture`
would stay grey forever. A **zero-channel** output view is returned instead: observation happens as
usual and the render side writes zero channels (every write point of `AudioBlock` loops over
`output.channels()`).

Why in-place looks at "the same plane pointers": CLAP has no concept like VST3's "same bus
structure"; the host only guarantees that the input and output plane pointers **may be equal**.
Comparing the pointers per channel is the only reliable criterion here (and it only affects the
optional silence-mask hint).

## `process_block`

Validates and passes one audio block through. Returns `false` when the host layout is illegal (the
output must be discarded).

Why only "translate + pass through" remains: the in-place "read everything first, then write",
mono downmix and skipping inactive channels now have a single implementation
(`AudioBlock::pass_through`).

It now serves only two places: the F64 width is handled by `silence_outputs` separately; this
function stays for the pass-through fixture (`audio/tests.rs`) and the conservative "nothing to
process" branch. Real playback goes through `ExtensionOwner::process_audio`.

F64 is not processed: the output is conservatively zeroed but success is still returned (same
convention as VST3 kSample64). The decision is by width and not by the return value of
`silence_outputs`, because the latter now also serves "unsupported bus shape" and clears both
widths; using it as the criterion would silence a normal 32-bit block as if it were 64-bit.

## `transport_position`

Derives the project position (sample frames) from the CLAP transport; both timelines are accepted,
and `None` when neither exists.

Why it is a function: it is the **only** "host time to project frame" conversion. The capture
form's observation uses it, and the `BlockContext` that the ARA form feeds into the shared capture
path uses it too. Two copies would sooner or later diverge on hosts that "give beats but not
seconds" (REAPER's CLAP is one of them).

## Tests (`audio/tests.rs`)

- A null transport used to be translated to `project_time_samples = 0`, so "the host said nothing"
  was read by the render layer as "this block is at project frame 0" and an offline block took audio
  from the start of the snapshot. It must now follow the same path as VST3's
  `process_context == nullptr`.
- A transport that gives only tempo / meter (no position axis) must map to `None` just like a null
  transport; inventing 0 is the same data-correctness failure.
- Per-instance state: sample rate / render / transport used to be process-level statics, so a second
  instance activating in the same host process overwrote the first and project-position conversion
  and offline flags got mixed up. Multiple instances are the norm in a DAW, not an edge case.
- The beat axis: REAPER's CLAP transport measurably gives only `HAS_BEATS_TIMELINE + HAS_TEMPO`. An
  implementation that only accepts the seconds axis would keep `project_time_samples` at 0 on such
  hosts ("the capture button stays grey forever"), so beats + tempo must convert to the same project
  position.
