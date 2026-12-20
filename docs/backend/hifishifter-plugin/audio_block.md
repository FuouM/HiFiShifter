# audio_block.rs

Source: `backend/hifishifter-plugin/src/audio_block.rs`

The sample plane view of one audio block, independent of the host ABI.

## Why it exists

`crate::block_context::BlockContext` describes the timing facts of a block, while the output path also
reads and writes the planes themselves: how many channels the host declared, where each channel's
writable pointer is, where the silence mask is written back, and whether input and output are the same
bus. These used to appear directly in the signatures of the render path in the form of VST3
`ProcessData` / `AudioBusBuffers`, so any other format wanting the same render logic had to forge a VST3
struct first, treating the ABI as an intermediate language.

Now this layer describes only planes: the VST3 side reads the pointer array once in
`crate::audio_abi::block_from_vst3`, the CLAP side builds the same struct from `clap_audio_buffer_t`, and
both then run the same code.

## Why planes are raw pointers and not slices

A host may legally use the same memory as both input and output (in-place); the input `&[f32]` and the
output `&mut [f32]` would then be overlapping borrows, which is undefined behaviour and not a negotiable
boundary. This file therefore only carries addresses as raw pointers; reads and writes happen at the call
sites under the existing contract "exclusive to this callback" (same as the pass-through function of the
ABI layer).

## `OutputBus`

Why the silence mask is a `&mut u64` and not a field: it must be written back to the host's struct (VST3:
`AudioBusBuffers::silence_flags`, CLAP: a local `u64`), and the two live in different places. With one
write outlet, writing the mask has a single implementation.

`OutputBus::new` sets the mask to "all silent" at construction because `silence_flags` means "which
channels of what has been written in this block are all zero"; before any sample is written "all silent"
is the only honest initial value, and each write point clears bits for the non-zero samples it really
wrote.

## `BufferAudit`

Why three numbers together: they answer one question, "did any frame of this block never get written, and
which planes could not be pre-filled because they share memory with the input". Three separate return
values would make callers reassemble them in the log line; a wrong order would not error but would make
the field read a wrong diagnosis.

## `InputBus`

Why it holds the pointer-array address by value and not a reference: under an in-place host it points at
the same memory as `OutputBus`, and creating a shared reference creates an alias. It stores only where the
array is and how many entries it has and takes the pointer again when reading, the same idea as the
historical way pass-through functions copy the bus header.

`InputBus::pointer` ignores `silence_flags`: the bit is only an optional hint that "these samples are all
zero" and the buffer must still be readable when it is set. Treating it as "no input" would let the plugin
silence a track that does have sound (see the same note at `audio_abi::capture_view`).

`InputBus::planes` leaves the lifetime to the caller: `self` is a by-value description that does not
borrow the host buffers while the slices must live as long as "this callback". Having the caller promise
this in the unsafe contract is more honest than pretending to borrow here, and it also avoids borrowing
the remaining fields of `AudioBlock` along with it.

## `AudioBlock`

Why `frames` / `mode` are included: "how long this block is and which process stream it belongs to" is
one fact every branch of the render path reads, and it used to be read on the spot from
`ProcessData::num_samples` and `ProcessData::process_mode`; two formats each reading it once adds a place
that can drift.

`in_place`: `silence_flags` is written in the bus struct. In-place, the "all silent" we write for our own
output would be read by our own capture in the **next** block as "the host gave no input". The mask is only
an optional hint that saves the host work, and skipping it in-place costs nothing.

## `AudioBlock::clear_output`

Why `num_channels` and not a hard-coded 2: buses accept any channel count (see
`audio_abi::validate_bus`); clamping to 2 would leave channels 3..N holding the leftovers of the previous
callback while rendering writes only the first two, so surround channels would output garbage. Why no mask
in place: see `in_place`.

## `AudioBlock::output_plane_aliases_input`

Why per plane and not only `in_place`: `in_place` is a bus-level fact (input and output are the same
`AudioBusBuffers`), but a host may also let only some channels share planes, or swap the left and right
planes. The diagnostic writes "output", and writing any output plane that overlaps the input changes the
samples the host fed us; that was exactly the cause of VEGAS pass-through output at +inf dB: the audit
first wrote the shared plane as NaN, pass-through then read it back "unchanged", and the host level meter
displayed NaN as +inf.

Why byte ranges and not pointer equality: a host may legally give two planes with different start
addresses whose memory ranges overlap (partial aliasing); comparing equality would miss that case, which
would be corrupted just the same.

Why all declared input channels and not only `channels()`: a multichannel bus processes only the first
two, but an output plane 3..N overlapping any input plane would also change host memory. A diagnostic that
touches no input memory at all is the simpler and safer boundary.

## `AudioBlock::poison_outputs`

Why it exists: "leftover in the output buffer" is one of the directions users raised. If a branch writes
only half, the host plays the previous content (in-place, even the original input) as this output.
Reading the branches can argue that each writes everything under stereo, but an argument is not evidence.
Pre-filling a value normal arithmetic cannot produce (NaN) and scanning after the callback returns makes
any frame still NaN a missed write, so one playback can read "is there a miss, and at which tier".

Why aliased planes must be skipped: under an in-place host the output plane is the input plane. Pre-filling
would write the input as NaN, and the pass-through branch has no second copy of the original input to write
when `source == target`, so it would leave the NaN to the host. A diagnostic may expose a bug and must
never change the behaviour it diagnoses.

Why in the neutral layer: the branches that miss writes belong to output arbitration (`render_block`),
independent of the shell; both formats must be measured by the same ruler.

## `AudioBlock::count_unwritten`

Why accumulated per channel and not just total frames: "channels 3 and 4 not written at all" and "two
channels each missing half" are two different things by ear (the former is surround leftovers, the latter
tearing inside a block), and only per-channel readings tell them apart. Why aliased planes do not count as
unwritten: they should never have been pre-filled (see `poison_outputs`); reporting host-passed-through
planes as "missed" would leave a false alarm on every in-place playback and drown the real misses.

## `AudioBlock::sanitize_non_finite_outputs`

Why it is called only when the audit found misses: output on the normal path is all finite numbers; this
function is the last safety net: a diagnostic may expose a bug but must never make the host receive NaN.
The VEGAS level meter displays NaN as +inf dB, so the user sees "the audio explodes" while the real cause
is only a diagnostic pre-fill. Aliased planes are not scrubbed either: they belong to the input, writing
them would change the samples the host fed us, and a NaN already there is the host's input, not something
this plugin can fix.

## `AudioBlock::pass_through`

Why both sources are read before writing each frame: a host may legally use the same buffer as input and
output, or even swap two complete planes; reading before writing makes both aliasing shapes correct.
